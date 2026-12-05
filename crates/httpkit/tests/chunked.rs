//! Functional tests for the chunked decoder. Test names begin with the `ROADMAP.md` row id they
//! pin (`.` and `-` written as `_`). Rule citations are RFC 9112 unless another RFC is named; the
//! text was read through the primarysource tools.
#![allow(missing_docs)]

use httpkit::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress, TrailerField};

type Outcome = Result<(Vec<u8>, usize, Progress), ChunkedError>;

fn decode(input: &[u8], limits: ChunkedLimits) -> Outcome {
    let mut d = ChunkedDecoder::new(limits);
    let mut out = Vec::new();
    let (n, p) = d.feed(input, &mut out)?;
    Ok((out, n, p))
}

fn ok(input: &[u8]) -> Vec<u8> {
    let (out, n, p) = decode(input, ChunkedLimits::default()).unwrap();
    assert_eq!(p, Progress::Done, "{input:?}");
    assert_eq!(n, input.len());
    out
}

fn err(input: &[u8]) -> ChunkedError {
    err_with(input, ChunkedLimits::default())
}

fn err_with(input: &[u8], limits: ChunkedLimits) -> ChunkedError {
    match decode(input, limits) {
        Err(e) => e,
        Ok((_, _, Progress::Done)) => panic!("accepted {input:?}"),
        Ok((_, _, Progress::NeedMore)) => {
            // a prefix: the end of input must still be an error
            let mut d = ChunkedDecoder::new(limits);
            let mut out = Vec::new();
            d.feed(input, &mut out).unwrap();
            d.finish().expect_err("incomplete input accepted")
        }
    }
}

fn limits() -> ChunkedLimits {
    ChunkedLimits::default()
}

/// RFC 9112 section 7.1 paragraph 2 (grammar) and section 7.1.3 paragraph 2 (the decoding
/// pseudo-code): chunks are concatenated, the zero chunk and the empty line end the body.
#[test]
fn body_te_chunked_decodes_chunks_in_order() {
    assert_eq!(ok(b"5\r\nhello\r\n0\r\n\r\n"), b"hello");
    assert_eq!(ok(b"1\r\na\r\n2\r\nbc\r\n3\r\ndef\r\n0\r\n\r\n"), b"abcdef");
    assert_eq!(ok(b"0\r\n\r\n"), b"");
}

/// Section 7.1 paragraph 3: complete at the zero chunk, an optional trailer section and the empty
/// line. Octets after that are the next message and are not consumed.
#[test]
fn body_te_chunked_stops_at_the_final_empty_line() {
    let input = b"5\r\nhello\r\n0\r\n\r\nGET / HTTP/1.1\r\n";
    let (out, n, p) = decode(input, limits()).unwrap();
    assert_eq!((out.as_slice(), n, p), (&b"hello"[..], 15, Progress::Done));
    let mut d = ChunkedDecoder::new(limits());
    let mut out = Vec::new();
    d.feed(input, &mut out).unwrap();
    assert!(d.is_done());
    assert_eq!(d.feed(b"more", &mut out), Ok((0, Progress::Done)));
    assert_eq!(out, b"hello");
    assert_eq!(d.finish(), Ok(()));
}

/// Section 7.1 paragraph 2: `chunk-size = 1*HEXDIG`; HEXDIG is case-insensitive (RFC 5234
/// section 2.3; erratum 7214, which asked for upper case only, was rejected).
#[test]
fn smug_chunk_size_accepts_hex_digits_of_either_case_and_leading_zeros() {
    let ten = b"0123456789";
    for size in ["a", "A", "0a", "000a", "00000000000000000000000000a"] {
        let mut m = b"".to_vec();
        m.extend_from_slice(size.as_bytes());
        m.extend_from_slice(b"\r\n0123456789\r\n0\r\n\r\n");
        assert_eq!(ok(&m), ten, "{size}");
    }
    let body = vec![b'z'; 0x1f];
    let mut m = b"1f\r\n".to_vec();
    m.extend_from_slice(&body);
    m.extend_from_slice(b"\r\n1F\r\n");
    m.extend_from_slice(&body);
    m.extend_from_slice(b"\r\n0\r\n\r\n");
    assert_eq!(ok(&m).len(), 0x3e);
    // last-chunk = 1*("0"): any number of zeros
    assert_eq!(ok(b"00\r\n\r\n"), b"");
    assert_eq!(ok(b"0000\r\n\r\n"), b"");
}

/// Section 7.1 paragraph 2: a chunk-size line that is empty, has a sign, a `0x` prefix, a
/// non-hex digit, or whitespace is an error (ROADMAP `smug.chunk-size`).
#[test]
fn smug_chunk_size_refuses_everything_but_hex_digits() {
    let cases: &[&[u8]] = &[
        b"\r\n",
        b"+5\r\nhello\r\n0\r\n\r\n",
        b"-5\r\nhello\r\n0\r\n\r\n",
        b"0x5\r\nhello\r\n0\r\n\r\n",
        b"0X5\r\nhello\r\n0\r\n\r\n",
        b" 5\r\nhello\r\n0\r\n\r\n",
        b"\t5\r\nhello\r\n0\r\n\r\n",
        b"g\r\n",
        b"5g\r\nhello\r\n0\r\n\r\n",
        b"5.0\r\nhello\r\n0\r\n\r\n",
        b"5_0\r\nhello\r\n0\r\n\r\n",
        b"\x005\r\nhello\r\n0\r\n\r\n",
        b"5\x00\r\nhello\r\n0\r\n\r\n",
        b"\xff\r\n",
        b"\xef\xbc\x95\r\n",
    ];
    for c in cases {
        assert_eq!(err(c), ChunkedError::ChunkSizeSyntax, "{c:?}");
    }
    // trailing whitespace is only legal as part of an extension (section 7.1.1 paragraph 2), so
    // a size followed by BWS and the end of the line is not a size line
    assert_eq!(
        err(b"5 \r\nhello\r\n0\r\n\r\n"),
        ChunkedError::ExtensionSyntax
    );
    assert_eq!(
        err(b"5\t\r\nhello\r\n0\r\n\r\n"),
        ChunkedError::ExtensionSyntax
    );
}

/// Section 7.1 paragraph 5: very large sizes MUST NOT overflow. 2^64 does not fit; 2^64-1 does
/// and is then refused by the body limit before any data is read, unless the limit allows it.
#[test]
fn smug_chunk_size_overflow_is_an_error_not_a_wrap() {
    let huge = ChunkedLimits {
        max_body: u64::MAX,
        ..limits()
    };
    assert_eq!(
        err_with(b"10000000000000000\r\n", huge),
        ChunkedError::ChunkSizeOverflow
    );
    assert_eq!(
        err_with(b"1ffffffffffffffff\r\n", huge),
        ChunkedError::ChunkSizeOverflow
    );
    assert_eq!(
        err_with(b"fffffffffffffffff\r\n", huge),
        ChunkedError::ChunkSizeOverflow
    );
    // the wrap-around value of 2^64 + 5 must not become a 5-octet chunk
    assert_eq!(
        err_with(b"10000000000000005\r\nhello\r\n0\r\n\r\n", huge),
        ChunkedError::ChunkSizeOverflow
    );
    // 2^64 - 1 fits
    let mut d = ChunkedDecoder::new(huge);
    let mut out = Vec::new();
    assert_eq!(
        d.feed(b"ffffffffffffffff\r\nabc", &mut out),
        Ok((21, Progress::NeedMore))
    );
    assert_eq!(out, b"abc");
    // leading zeros do not count towards the width
    let wide = ChunkedLimits {
        max_size_line: 200,
        ..limits()
    };
    let mut m = vec![b'0'; 100];
    m.extend_from_slice(b"5\r\nhello\r\n0\r\n\r\n");
    assert_eq!(decode(&m, wide).unwrap().0, b"hello");
    // 2^63 is not 2^64
    assert_eq!(
        err_with(b"8000000000000000\r\n", limits()),
        ChunkedError::BodyTooLarge
    );
}

/// Section 7.1 paragraph 5 and RFC 9110 section 17.5 paragraph 4: a size that fits the integer
/// but exceeds `max_body` is refused when its line ends, before any data is read.
#[test]
fn smug_chunk_size_over_max_body_is_refused_before_any_data() {
    let l = ChunkedLimits {
        max_body: 5,
        ..limits()
    };
    let mut d = ChunkedDecoder::new(l);
    let mut out = Vec::new();
    assert_eq!(d.feed(b"6\r\n", &mut out), Err(ChunkedError::BodyTooLarge));
    assert_eq!(out.len(), 0);
    assert_eq!(d.feed(b"abcdef", &mut out), Err(ChunkedError::BodyTooLarge));
    assert_eq!(out.len(), 0);
    // exact fit is accepted
    assert_eq!(decode(b"5\r\nhello\r\n0\r\n\r\n", l).unwrap().0, b"hello");
    // two chunks that together exceed it
    assert_eq!(
        err_with(b"3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n", l),
        ChunkedError::BodyTooLarge
    );
    assert_eq!(
        decode(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n", l).unwrap().0,
        b"abcde"
    );
    // a zero limit allows only an empty body
    let zero = ChunkedLimits {
        max_body: 0,
        ..limits()
    };
    assert_eq!(
        err_with(b"1\r\nx\r\n0\r\n\r\n", zero),
        ChunkedError::BodyTooLarge
    );
    assert!(decode(b"0\r\n\r\n", zero).is_ok());
}

/// Section 7.1 paragraph 2: `chunk-data CRLF`, nothing else.
#[test]
fn smug_chunk_framing_requires_exactly_crlf_after_data() {
    // extra octets, wrong octets, a bare LF, a bare CR, a missing terminator
    assert_eq!(err(b"1\r\nxxx\r\n0\r\n\r\n"), ChunkedError::DataTerminator);
    assert_eq!(err(b"1\r\nx0\r\n\r\n"), ChunkedError::DataTerminator);
    assert_eq!(err(b"1\r\nx \r\n0\r\n\r\n"), ChunkedError::DataTerminator);
    assert_eq!(err(b"1\r\nx\n0\r\n\r\n"), ChunkedError::BareLf);
    assert_eq!(err(b"1\r\nx\rX0\r\n\r\n"), ChunkedError::BareCr);
    assert_eq!(err(b"1\r\nx\r\r\n0\r\n\r\n"), ChunkedError::BareCr);
    // the data is the declared length: one short and the size line of the next chunk is data
    assert_eq!(err(b"3\r\nab\r\n0\r\n\r\n"), ChunkedError::BareLf);
    // a data octet that looks like a CRLF is data
    assert_eq!(ok(b"2\r\n\r\n\r\n0\r\n\r\n"), b"\r\n");
    // a bare LF or CR in a size line
    assert_eq!(err(b"1\nx\r\n0\r\n\r\n"), ChunkedError::BareLf);
    assert_eq!(err(b"1\rx\r\n0\r\n\r\n"), ChunkedError::BareCr);
    assert_eq!(err(b"\n1\r\nx\r\n0\r\n\r\n"), ChunkedError::BareLf);
    assert_eq!(err(b"1\r\nx\r\n0\n\n"), ChunkedError::BareLf);
}

/// Section 7.1 paragraph 3 and paragraph 2: the last-chunk must be followed by a trailer section
/// and an empty line; stopping earlier is not a complete body.
#[test]
fn smug_chunk_framing_last_chunk_needs_the_empty_line() {
    for cut in [
        &b"0\r\n"[..],
        b"0\r\n\r",
        b"0",
        b"",
        b"0\r",
        b"5\r\nhello\r\n0\r\n",
    ] {
        let mut d = ChunkedDecoder::new(limits());
        let mut out = Vec::new();
        assert_eq!(d.feed(cut, &mut out), Ok((cut.len(), Progress::NeedMore)));
        assert!(!d.is_done());
        assert_eq!(d.finish(), Err(ChunkedError::Truncated), "{cut:?}");
    }
    assert_eq!(err(b"0\r\n\n"), ChunkedError::BareLf);
    assert_eq!(err(b"0\r\n\rX"), ChunkedError::BareCr);
    assert_eq!(err(b"0\r\n\r\r"), ChunkedError::BareCr);
    assert_eq!(err(b"0\r\nX\r\n\r\n"), ChunkedError::TrailerSyntax);
    // the empty line is not optional even after a trailer field
    let mut d = ChunkedDecoder::new(limits());
    let mut out = Vec::new();
    assert_eq!(
        d.feed(b"0\r\nA: b\r\n", &mut out),
        Ok((9, Progress::NeedMore))
    );
    assert_eq!(d.finish(), Err(ChunkedError::Truncated));
}

/// An error is sticky and `finish` repeats it.
#[test]
fn smug_chunk_framing_error_is_sticky() {
    let mut d = ChunkedDecoder::new(limits());
    let mut out = Vec::new();
    assert_eq!(d.feed(b"x", &mut out), Err(ChunkedError::ChunkSizeSyntax));
    assert_eq!(
        d.feed(b"5\r\nhello\r\n0\r\n\r\n", &mut out),
        Err(ChunkedError::ChunkSizeSyntax)
    );
    assert_eq!(out.len(), 0);
    assert_eq!(d.finish(), Err(ChunkedError::ChunkSizeSyntax));
}

/// Section 7.1.1 paragraph 2: `chunk-ext = *( BWS ";" BWS chunk-ext-name [ BWS "=" BWS
/// chunk-ext-val ] )`, value a token or a quoted-string (RFC 9110 sections 5.6.2, 5.6.4).
/// Paragraph 4: unrecognised extensions MUST be ignored, so the body is the same with any.
#[test]
fn body_chunked_ext_accepts_the_grammar_and_ignores_it() {
    let forms: &[&str] = &[
        ";a",
        ";a=b",
        ";a=\"b\"",
        ";a=\"\"",
        ";a=\"b c\"",
        ";a=\"b\\\"c\"",
        ";a=\"b\\\\\"",
        ";a=\"\\ \"",
        ";a=\"semi;colon=equals,comma\"",
        ";a;b;c",
        ";a=1;b=2;c=\"3\"",
        " ;a",
        "\t;a",
        "; a",
        ";\ta",
        " ; a = b",
        ";a =b",
        ";a= b",
        ";a=b ;c",
        ";a=\"b\" ;c",
        ";a=\"b\";c",
        ";a ;b",
        ";a ; b = c ",
        ";a=\"b\"  ",
        ";a  ",
        ";!#$%&'*+-.^_`|~09azAZ=!#$%&'*+-.^_`|~09azAZ",
        ";sig=\"ab\\cd\"",
    ];
    for f in forms {
        // ";a ; b = c " ends in BWS, which the grammar does not allow before CRLF
        let trailing_ws = f.ends_with(' ') || f.ends_with('\t');
        for last in [false, true] {
            let mut m = b"5".to_vec();
            if !last {
                m.extend_from_slice(f.as_bytes());
            }
            m.extend_from_slice(b"\r\nhello\r\n0");
            if last {
                m.extend_from_slice(f.as_bytes());
            }
            m.extend_from_slice(b"\r\n\r\n");
            if trailing_ws {
                assert_eq!(err(&m), ChunkedError::ExtensionSyntax, "{f:?}");
            } else {
                assert_eq!(ok(&m), b"hello", "{f:?} last={last}");
            }
        }
    }
}

/// Section 7.1.1 paragraph 2: anything that is not the grammar is an error.
#[test]
fn body_chunked_ext_refuses_what_the_grammar_does_not_allow() {
    let forms: &[&[u8]] = &[
        b";",          // no name
        b";=b",        // no name
        b"; =b",       // no name
        b";a=",        // no value
        b";a= ",       // no value
        b";a=;b",      // no value
        b";a==b",      // two equals
        b";a=b=c",     // two equals
        b" a",         // no semicolon
        b";a b",       // name then another token
        b";a=b c",     // value then another token
        b";a=\"b\"c",  // garbage after the closing quote
        b";a=\"b",     // unterminated quote
        b";a=\"b\\",   // unterminated pair
        b";a=\"b\"\"", // second quote
        b";a(b)",      // delimiter in the name
        b";a=b/c",     // delimiter in the value
        b";a=b,c",     // comma in the token value
        b";a@",        // delimiter
        b";a=\"\x00\"",
        b";a=\"\x01\"",
        b";a=\"\x7f\"",
        b";a=\"\x80\"",
        b";a=\"\xff\"",
        b";a=\"\\\x00\"",
        b";a=\"\\\x80\"",
        b";\x00",
        b";a\x00",
        b";a=\x00",
        b";a=b\x00",
        b";a\x0b",
        b";a=b\x0c",
        b";\xff",
        b";a=\xff",
        b"; \x00a",
        b";a;",
        b";a;;b",
        b" ",
        b"\t",
        b" ;",
        b";a ;",
        b";a= =b",
        b";a ==b",
        b";a b=c",
        b";a=b =c",
        b";a=\"b\" =c",
        b";a=\"b\" b",
        b";a=\"b\" \"c\"",
    ];
    for f in forms {
        let mut m = b"5".to_vec();
        m.extend_from_slice(f);
        m.extend_from_slice(b"\r\nhello\r\n0\r\n\r\n");
        assert_eq!(err(&m), ChunkedError::ExtensionSyntax, "{f:?}");
    }
}

/// RFC 9112 section 2.2 paragraph 4: a bare CR is invalid; section 7.1 line terminators are CRLF.
/// `smug.cr-only`, `smug.lf-only` shapes inside an extension.
#[test]
fn smug_chunk_framing_cr_and_lf_inside_extensions_are_refused() {
    for f in [
        &b";a=b\rX"[..],
        b";a=\"b\rc\"",
        b";a=\"b\nc\"",
        b";a=b\n",
        b";a\n",
        b";\n",
        b" \n",
        b";a=\"b\r\n\"",
        b";a=\"\\\r\"",
        b";a=\"\\\n\"",
    ] {
        let mut m = b"5".to_vec();
        m.extend_from_slice(f);
        m.extend_from_slice(b"\r\nhello\r\n0\r\n\r\n");
        assert!(
            matches!(
                err(&m),
                ChunkedError::ExtensionSyntax | ChunkedError::BareLf | ChunkedError::BareCr
            ),
            "{f:?}"
        );
    }
    assert_eq!(err(b"5;a\n"), ChunkedError::BareLf);
    assert_eq!(err(b"5;a=b\rX"), ChunkedError::BareCr);
    assert_eq!(err(b"5;a=\"b\rc\""), ChunkedError::ExtensionSyntax);
}

/// Section 7.1.1 paragraph 4: total extension length per request is limited; exactly the limit
/// is accepted, one more is refused. Extension octets are everything after the size digits,
/// excluding the CRLF.
#[test]
fn body_chunked_ext_total_is_bounded_with_an_inclusive_limit() {
    let l = |n| ChunkedLimits {
        max_chunk_ext_total: n,
        ..limits()
    };
    // ";ab" is 3 octets
    assert!(decode(b"1;ab\r\nx\r\n0\r\n\r\n", l(3)).is_ok());
    assert_eq!(
        err_with(b"1;ab\r\nx\r\n0\r\n\r\n", l(2)),
        ChunkedError::ExtensionsTooLarge
    );
    // whitespace after the digits counts: " ;ab" is 4
    assert!(decode(b"1 ;ab\r\nx\r\n0\r\n\r\n", l(4)).is_ok());
    assert_eq!(
        err_with(b"1 ;ab\r\nx\r\n0\r\n\r\n", l(3)),
        ChunkedError::ExtensionsTooLarge
    );
    // a quoted value counts its quotes and escapes
    assert!(decode(b"1;a=\"\\\"\"\r\nx\r\n0\r\n\r\n", l(7)).is_ok());
    assert_eq!(
        err_with(b"1;a=\"\\\"\"\r\nx\r\n0\r\n\r\n", l(6)),
        ChunkedError::ExtensionsTooLarge
    );
    // the total is across chunks and includes the last-chunk
    let two = b"1;a\r\nx\r\n1;a\r\ny\r\n0;a\r\n\r\n";
    assert!(decode(two, l(6)).is_ok());
    assert_eq!(err_with(two, l(5)), ChunkedError::ExtensionsTooLarge);
    // none allowed
    assert!(decode(b"1\r\nx\r\n0\r\n\r\n", l(0)).is_ok());
    assert_eq!(
        err_with(b"1;\r\nx\r\n0\r\n\r\n", l(0)),
        ChunkedError::ExtensionsTooLarge
    );
    // trailer octets are not extension octets
    assert!(decode(b"1\r\nx\r\n0\r\nA: b\r\n\r\n", l(0)).is_ok());
    // the digits are not extension octets
    assert!(decode(b"0000001\r\nx\r\n0000\r\n\r\n", l(0)).is_ok());
}

/// Same row, other shape: one very long extension and many short ones, both bounded.
#[test]
fn hdr_chunk_ext_size_long_and_many_are_both_bounded() {
    let l = ChunkedLimits {
        max_chunk_ext_total: 100,
        max_size_line: 10_000,
        ..limits()
    };
    let mut long = b"1;".to_vec();
    long.extend(std::iter::repeat_n(b'a', 200));
    long.extend_from_slice(b"\r\nx\r\n0\r\n\r\n");
    assert_eq!(err_with(&long, l), ChunkedError::ExtensionsTooLarge);
    let mut many = b"1".to_vec();
    for _ in 0..60 {
        many.extend_from_slice(b";a");
    }
    many.extend_from_slice(b"\r\nx\r\n0\r\n\r\n");
    assert_eq!(err_with(&many, l), ChunkedError::ExtensionsTooLarge);
    let mut fits = b"1".to_vec();
    for _ in 0..50 {
        fits.extend_from_slice(b";a");
    }
    fits.extend_from_slice(b"\r\nx\r\n0\r\n\r\n");
    assert!(decode(&fits, l).is_ok());
    // many chunks each with a short extension add up
    let mut across = Vec::new();
    for _ in 0..40 {
        across.extend_from_slice(b"1;ab\r\nx\r\n");
    }
    across.extend_from_slice(b"0\r\n\r\n");
    assert_eq!(err_with(&across, l), ChunkedError::ExtensionsTooLarge);
}

/// The size line has its own limit, which also stops an endless run of leading zeros.
#[test]
fn hdr_chunk_ext_size_size_line_limit_is_inclusive() {
    let l = |n| ChunkedLimits {
        max_size_line: n,
        ..limits()
    };
    assert!(decode(b"0001\r\nx\r\n0\r\n\r\n", l(4)).is_ok());
    assert_eq!(
        err_with(b"00001\r\nx\r\n0\r\n\r\n", l(4)),
        ChunkedError::SizeLineTooLong
    );
    assert!(decode(b"1;abc\r\nx\r\n0\r\n\r\n", l(5)).is_ok());
    assert_eq!(
        err_with(b"1;abc\r\nx\r\n0\r\n\r\n", l(4)),
        ChunkedError::SizeLineTooLong
    );
    // the limit is per line, not per message
    assert!(decode(b"0001\r\nx\r\n0001\r\nx\r\n0000\r\n\r\n", l(4)).is_ok());
    // a limit of zero refuses every size line
    assert_eq!(err_with(b"0\r\n\r\n", l(0)), ChunkedError::SizeLineTooLong);
}

/// Section 7.1.2 paragraph 2: `trailer-section = *( field-line CRLF )`; paragraph 3: retained
/// trailer fields are stored separately from the header section (here: in the decoder).
#[test]
fn body_chunked_trailer_fields_are_returned_separately() {
    let mut d = ChunkedDecoder::new(limits());
    let mut out = Vec::new();
    let input = b"3\r\nabc\r\n0\r\nX-Sum: abc\r\nA:b\r\nE:\r\nSp:  a  b \t\r\nA: second\r\n\r\n";
    assert_eq!(d.feed(input, &mut out), Ok((input.len(), Progress::Done)));
    assert_eq!(out, b"abc");
    let f = |n: &str, v: &str| TrailerField {
        name: n.into(),
        value: v.into(),
    };
    assert_eq!(
        d.trailers(),
        [
            f("X-Sum", "abc"),
            f("A", "b"),
            f("E", ""),
            f("Sp", "a  b"),
            f("A", "second")
        ]
    );
    assert_eq!(d.take_trailers().len(), 5);
    assert_eq!(d.trailers().len(), 0);
}

/// RFC 9112 section 5.1 paragraph 2 (no whitespace before the colon), section 5.2 paragraph 4
/// (obs-fold), RFC 9110 section 5.5 paragraph 5 (CR, LF, NUL invalid; other CTLs invalid) applied
/// to trailer fields.
#[test]
fn body_chunked_trailer_uses_the_field_line_rules() {
    let syntax: &[&[u8]] = &[
        b"A : b\r\n",
        b"A\t: b\r\n",
        b" A: b\r\n",
        b"\tA: b\r\n",
        b"A: b\r\n c\r\n",
        b"A: b\r\n\tc\r\n",
        b": b\r\n",
        b"A\r\n",
        b"A b: c\r\n",
        b"A@: b\r\n",
        b"A(: b\r\n",
        b"A\x00: b\r\n",
        b"\x00A: b\r\n",
        b"\xffA: b\r\n",
        b"A\x80: b\r\n",
        b"\x01\r\n",
        b"\"A\": b\r\n",
    ];
    for t in syntax {
        let mut m = b"0\r\n".to_vec();
        m.extend_from_slice(t);
        m.extend_from_slice(b"\r\n");
        assert_eq!(err(&m), ChunkedError::TrailerSyntax, "{t:?}");
    }
    let value: &[&[u8]] = &[
        b"A: b\x00c\r\n",
        b"A:\x00\r\n",
        b"A: \x00\r\n",
        b"A: b\x01\r\n",
        b"A: b\x08c\r\n",
        b"A: b\x0bc\r\n",
        b"A: b\x0cc\r\n",
        b"A: b\x1fc\r\n",
        b"A: b\x7fc\r\n",
        b"A: b\x80c\r\n",
        b"A: b\xffc\r\n",
        b"A:\x7f\r\n",
        b"A:\xff\r\n",
    ];
    for t in value {
        let mut m = b"0\r\n".to_vec();
        m.extend_from_slice(t);
        m.extend_from_slice(b"\r\n");
        assert_eq!(err(&m), ChunkedError::TrailerValue, "{t:?}");
    }
    // bare LF, bare CR, in a name, in a value and as a line end
    assert_eq!(err(b"0\r\nA: b\n\r\n"), ChunkedError::BareLf);
    assert_eq!(err(b"0\r\nA\n"), ChunkedError::BareLf);
    assert_eq!(err(b"0\r\nA:\n"), ChunkedError::BareLf);
    assert_eq!(err(b"0\r\nA: b\rc\r\n\r\n"), ChunkedError::BareCr);
    assert_eq!(err(b"0\r\nA: b\r\r\n\r\n"), ChunkedError::BareCr);
    assert_eq!(err(b"0\r\nA:\rX"), ChunkedError::BareCr);
    assert_eq!(err(b"0\r\nA\rX"), ChunkedError::TrailerSyntax);
    assert_eq!(err(b"0\r\n\nA: b\r\n\r\n"), ChunkedError::BareLf);
    // HTAB and SP are allowed inside a value, every VCHAR is allowed
    let mut m = b"0\r\nA: b\tc d\r\nB: ".to_vec();
    m.extend((0x21u8..=0x7e).collect::<Vec<_>>());
    m.extend_from_slice(b"\r\n\r\n");
    let mut d = ChunkedDecoder::new(limits());
    let mut out = Vec::new();
    assert_eq!(d.feed(&m, &mut out), Ok((m.len(), Progress::Done)));
    assert_eq!(d.trailers()[0].value, "b\tc d");
    assert_eq!(d.trailers()[1].value.len(), 0x7e - 0x21 + 1);
}

/// RFC 9110 section 5.6.2 paragraph 2: every `tchar` is a legal field-name octet.
#[test]
fn body_chunked_trailer_names_accept_every_tchar() {
    let name = "!#$%&'*+-.^_`|~0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut m = b"0\r\n".to_vec();
    m.extend_from_slice(name.as_bytes());
    m.extend_from_slice(b": v\r\n\r\n");
    let mut d = ChunkedDecoder::new(limits());
    d.feed(&m, &mut Vec::new()).unwrap();
    assert_eq!(d.trailers()[0].name, name);
    // and no other octet is
    for b in 0u8..=255 {
        if name.as_bytes().contains(&b) || b == b':' {
            continue;
        }
        let m = [b"0\r\nA".as_slice(), &[b], b": v\r\n\r\n"].concat();
        assert!(decode(&m, limits()).is_err() || b == b'\r', "{b:#04x}");
        if b != b'\r' {
            assert!(decode(&m, limits()).is_err(), "{b:#04x}");
        }
    }
}

/// `hdr.trailer-size`: many fields and one huge field, bounded by the total and the field
/// count; exactly the limit is accepted. `A:b\r\n` is 5 octets.
#[test]
fn hdr_trailer_size_total_and_field_count_are_inclusive_limits() {
    let l = |total, fields| ChunkedLimits {
        max_trailer_total: total,
        max_trailer_fields: fields,
        ..limits()
    };
    let one = b"0\r\nA:b\r\n\r\n";
    assert!(decode(one, l(5, 1)).is_ok());
    assert_eq!(err_with(one, l(4, 1)), ChunkedError::TrailerTooLarge);
    assert_eq!(err_with(one, l(5, 0)), ChunkedError::TrailerTooManyFields);
    let two = b"0\r\nA:b\r\nC:d\r\n\r\n";
    assert!(decode(two, l(10, 2)).is_ok());
    assert_eq!(err_with(two, l(9, 2)), ChunkedError::TrailerTooLarge);
    assert_eq!(err_with(two, l(10, 1)), ChunkedError::TrailerTooManyFields);
    // the empty line that ends the section is not part of the total, and no trailer is fine
    assert!(decode(b"0\r\n\r\n", l(0, 0)).is_ok());
    assert!(decode(b"0\r\nA:b\r\n\r\n", l(5, 1)).is_ok());
    // one huge field
    let mut huge = b"0\r\nA: ".to_vec();
    huge.extend(std::iter::repeat_n(b'x', 10_000));
    huge.extend_from_slice(b"\r\n\r\n");
    assert_eq!(err_with(&huge, l(8192, 32)), ChunkedError::TrailerTooLarge);
    // a huge name
    let mut name = b"0\r\n".to_vec();
    name.extend(std::iter::repeat_n(b'N', 10_000));
    name.extend_from_slice(b": v\r\n\r\n");
    assert_eq!(err_with(&name, l(8192, 32)), ChunkedError::TrailerTooLarge);
    // many fields
    let mut many = b"0\r\n".to_vec();
    for _ in 0..33 {
        many.extend_from_slice(b"A:b\r\n");
    }
    many.extend_from_slice(b"\r\n");
    assert_eq!(
        err_with(&many, l(8192, 32)),
        ChunkedError::TrailerTooManyFields
    );
    // an empty value and whitespace-only value cost their octets
    assert!(decode(b"0\r\nA:\r\n\r\n", l(4, 1)).is_ok());
    assert_eq!(
        err_with(b"0\r\nA:\r\n\r\n", l(3, 1)),
        ChunkedError::TrailerTooLarge
    );
}

/// `hdr.chunk-count`: framing octets (every octet that is not chunk data) are budgeted, so a
/// body of many one-octet chunks cannot cost unbounded work. `1\r\nx\r\n` is 5 framing octets.
#[test]
fn hdr_chunk_count_overhead_limit_is_inclusive() {
    let l = |n| ChunkedLimits {
        max_chunk_overhead: n,
        ..limits()
    };
    let m = b"1\r\nx\r\n0\r\n\r\n"; // 5 + 5 framing octets
    assert!(decode(m, l(10)).is_ok());
    assert_eq!(err_with(m, l(9)), ChunkedError::OverheadExceeded);
    let mut d = ChunkedDecoder::new(l(10));
    d.feed(m, &mut Vec::new()).unwrap();
    assert_eq!(d.overhead(), 10);
    // data octets are free
    let mut big = b"400\r\n".to_vec();
    big.extend(std::iter::repeat_n(b'x', 0x400));
    big.extend_from_slice(b"\r\n0\r\n\r\n");
    assert!(decode(&big, l(12)).is_ok());
    assert_eq!(err_with(&big, l(11)), ChunkedError::OverheadExceeded);
    // extensions and trailers are framing too
    assert_eq!(
        err_with(b"1;abc\r\nx\r\n0\r\n\r\n", l(10)),
        ChunkedError::OverheadExceeded
    );
    assert_eq!(
        err_with(b"1\r\nx\r\n0\r\nA:b\r\n\r\n", l(10)),
        ChunkedError::OverheadExceeded
    );
}

/// `feed_with` hands data to a sink without a Vec, and counts agree.
#[test]
fn body_te_chunked_sink_receives_data_without_buffering() {
    let mut d = ChunkedDecoder::new(limits());
    let mut total = 0usize;
    let mut calls = 0usize;
    let input = b"3\r\nabc\r\n4\r\ndefg\r\n0\r\n\r\n";
    for b in input {
        d.feed_with(std::slice::from_ref(b), |s| {
            total += s.len();
            calls += 1;
        })
        .unwrap();
    }
    assert_eq!(total, 7);
    assert_eq!(calls, 7);
    assert_eq!(d.decoded_len(), 7);
    assert!(d.is_done());
}

#[test]
fn errors_display_and_classify() {
    use ChunkedError as E;
    let all = [
        E::ChunkSizeSyntax,
        E::ChunkSizeOverflow,
        E::BodyTooLarge,
        E::SizeLineTooLong,
        E::ExtensionSyntax,
        E::ExtensionsTooLarge,
        E::DataTerminator,
        E::BareLf,
        E::BareCr,
        E::OverheadExceeded,
        E::TrailerSyntax,
        E::TrailerValue,
        E::TrailerTooLarge,
        E::TrailerTooManyFields,
        E::Truncated,
    ];
    let msgs: std::collections::HashSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(msgs.len(), all.len());
    let limit: Vec<_> = all.iter().filter(|e| e.is_limit()).collect();
    assert_eq!(
        limit,
        [
            &E::BodyTooLarge,
            &E::SizeLineTooLong,
            &E::ExtensionsTooLarge,
            &E::OverheadExceeded,
            &E::TrailerTooLarge,
            &E::TrailerTooManyFields
        ]
    );
    let _: &dyn std::error::Error = &E::Truncated;
}

/// RFC 9110 section 5.6.4 paragraph 2: `qdtext = HTAB / SP / %x21 / %x23-5B / %x5D-7E / obs-text`
/// and `quoted-pair = "\" ( HTAB / SP / VCHAR / obs-text )`. Every qdtext octet below 0x80 is
/// accepted inside the quotes; DQUOTE and backslash only as a pair; controls, DEL and (by this
/// crate's stricter choice) obs-text are refused, bare or in a pair.
#[test]
fn body_chunked_ext_quoted_string_octet_classes() {
    let wrap = |inner: &[u8]| {
        let mut m = b"1;a=\"".to_vec();
        m.extend_from_slice(inner);
        m.extend_from_slice(b"\"\r\nx\r\n0\r\n\r\n");
        m
    };
    for b in 0u8..=255 {
        let qdtext = matches!(b, b'\t' | b' ' | 0x21 | 0x23..=0x5B | 0x5D..=0x7E);
        assert_eq!(
            decode(&wrap(&[b]), limits()).is_ok(),
            qdtext,
            "bare {b:#04x}"
        );
        let pair = matches!(b, b'\t' | b' ' | 0x21..=0x7E);
        assert_eq!(
            decode(&wrap(&[b'\\', b]), limits()).is_ok(),
            pair,
            "pair {b:#04x}"
        );
    }
}

/// RFC 9110 section 5.6.2 paragraph 2: a token extension name and value takes every `tchar` and
/// nothing else.
#[test]
fn body_chunked_ext_token_octet_classes() {
    let tchar = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    for b in 0u8..=255 {
        let name = [b"1;".as_slice(), &[b], b"\r\nx\r\n0\r\n\r\n"].concat();
        assert_eq!(decode(&name, limits()).is_ok(), tchar(b), "name {b:#04x}");
        let value = [b"1;a=".as_slice(), &[b], b"\r\nx\r\n0\r\n\r\n"].concat();
        assert_eq!(decode(&value, limits()).is_ok(), tchar(b), "value {b:#04x}");
        let tail = [b"1;a=b".as_slice(), &[b], b"\r\nx\r\n0\r\n\r\n"].concat();
        assert_eq!(decode(&tail, limits()).is_ok(), tchar(b), "tail {b:#04x}");
    }
}

/// Every octet in the size digits: exactly `HEXDIG` is accepted (RFC 9112 section 7.1
/// paragraph 2) with the value it stands for.
#[test]
fn smug_chunk_size_digit_values() {
    for b in 0u8..=255 {
        let m = [&[b][..], b"\r\n"].concat();
        let hex = b.is_ascii_hexdigit();
        let mut d = ChunkedDecoder::new(limits());
        let mut out = Vec::new();
        let r = d.feed(&m, &mut out);
        assert_eq!(r.is_ok(), hex, "{b:#04x}");
        if hex {
            let v = (b as char).to_digit(16).unwrap();
            // a chunk of that size: feed v octets and the CRLF, then the end
            let mut full = m.clone();
            full.extend(std::iter::repeat_n(b'z', v as usize));
            full.extend_from_slice(b"\r\n0\r\n\r\n");
            if v == 0 {
                // "0\r\n" starts the trailer; the rest is `\r\n0\r\n\r\n` after the end
                continue;
            }
            assert_eq!(decode(&full, limits()).unwrap().0.len(), v as usize);
        }
        // as the second digit too
        let m2 = [b"0", &[b][..], b"\r\n"].concat();
        assert_eq!(decode(&m2, limits()).is_ok(), hex, "second {b:#04x}");
    }
}
