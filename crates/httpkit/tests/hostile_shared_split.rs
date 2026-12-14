//! `hostile.differential` and `hostile.truncate`: every `smug.*` and `hdr.*` fixture in every
//! split across `feed` calls, and every prefix of every input to every public parser.
//!
//! The session is the only parser that takes requests in pieces; `ChunkedDecoder` is the other
//! incremental one. `parse_head`, `parse_authority`, `sanitize_path`, `evaluate_range` and
//! `parse_http_date` take a whole value, so they have prefixes but no splits.
#![allow(missing_docs)]

mod hostile_common;
mod hostile_shared_corpus;
mod hostile_shared_lex;

use hostile_common::{Run, run_cuts};
use hostile_shared_corpus::{
    Fixture, HIDDEN, config, extracted_chunked, files, hdr_fixtures, request_fixtures,
    small_limits, split_defects, valid_requests,
};
use httpkit::{
    ChunkedDecoder, ChunkedError, ChunkedLimits, Limits, Progress, RangeOutcome, TrailerField,
    evaluate_range, format_http_date, parse_head, parse_http_date, request::parse_authority,
    sanitize_path,
};

fn run(input: &[u8], cuts: &[usize], limits: Limits, outbuf: usize) -> Run {
    run_cuts(files(), config(limits), input, cuts, outbuf)
}

/// All at once, one cut at every offset, one byte at a time, and one byte at a time out.
fn every_split(name: &str, input: &[u8], limits: Limits) {
    let whole = run(input, &[], limits, 4096);
    for c in 0..=input.len() {
        assert_eq!(run(input, &[c], limits, 4096), whole, "{name}: cut {c}");
    }
    let every: Vec<usize> = (1..input.len()).collect();
    assert_eq!(run(input, &every, limits, 4096), whole, "{name}: bytewise");
    assert_eq!(run(input, &every, limits, 1), whole, "{name}: bytewise out");
}

fn with_hidden(f: &Fixture) -> Vec<u8> {
    let mut v = f.bytes.clone();
    v.extend_from_slice(HIDDEN.as_bytes());
    v
}

/// The corpus reader works: it finds the literal fixtures of every suite it reads.
#[test]
fn the_corpus_holds_the_fixtures_of_the_existing_suites() {
    let all = request_fixtures();
    assert!(all.len() > 300, "{}", all.len());
    for file in [
        "smuggling.rs",
        "hostile_smuggling.rs",
        "hostile_rows.rs",
        "parser.rs",
    ] {
        assert!(all.iter().any(|f| f.name.starts_with(file)), "{file}");
    }
    for needle in [
        &b"GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
        b"GET /x HTTP/1.1\r\nHost : h\r\n\r\n",
        b"GET / HTTP/1.1\nHost: h\n\n",
    ] {
        assert!(all.iter().any(|f| f.bytes == needle), "{needle:?}");
    }
    assert!(extracted_chunked().len() > 100);
}

#[test]
fn hostile_differential_every_smuggling_fixture_in_every_split() {
    for f in request_fixtures() {
        every_split(&f.name, &f.bytes, Limits::default());
        every_split(&f.name, &with_hidden(&f), Limits::default());
    }
}

#[test]
fn hostile_differential_every_limit_fixture_in_every_split() {
    let l = small_limits();
    for f in hdr_fixtures(&l) {
        every_split(&f.name, &f.bytes, l);
        every_split(&f.name, &with_hidden(&f), l);
    }
}

/// The same shapes at the default limits, one byte at a time and cut around each limit.
#[test]
fn hostile_differential_default_limit_fixtures() {
    let l = Limits::default();
    for f in hdr_fixtures(&l) {
        let input = with_hidden(&f);
        let whole = run(&input, &[], l, 65_536);
        for edge in [l.max_request_line, l.max_header_line, l.max_head] {
            for c in edge - 4..=edge + 48 {
                assert_eq!(run(&input, &[c], l, 65_536), whole, "{}: cut {c}", f.name);
            }
        }
        let every: Vec<usize> = (1..input.len()).collect();
        assert_eq!(
            run(&input, &every, l, 65_536),
            whole,
            "{}: bytewise",
            f.name
        );
    }
}

/// Known defect, not fixed here: see `docs/evidence-hostile.md`. A request line exactly at the
/// limit is refused with 414 when a read ends between its CR and its LF, and a request with both
/// an over-long line and a later bare LF is 414 or 400 according to the cut. Remove the `ignore`
/// when `Session::advance` is fixed.
#[test]
#[ignore = "session.rs: the answer depends on the cut (docs/evidence-hostile.md)"]
fn hostile_differential_known_split_defects() {
    let l = small_limits();
    let mut dependent = Vec::new();
    for f in split_defects(&l) {
        let whole = run(&f.bytes, &[], l, 4096);
        let cuts: Vec<usize> = (0..f.bytes.len())
            .filter(|&c| run(&f.bytes, &[c], l, 4096) != whole)
            .collect();
        if !cuts.is_empty() {
            dependent.push(format!("{} differs when cut at {cuts:?}", f.name));
        }
    }
    assert!(dependent.is_empty(), "{dependent:#?}");
}

#[derive(Debug, PartialEq)]
struct Decoded {
    out: Vec<u8>,
    result: Result<Progress, ChunkedError>,
    consumed: Option<usize>,
    trailers: Vec<TrailerField>,
}

fn decode(input: &[u8], cuts: &[usize]) -> Decoded {
    let mut d = ChunkedDecoder::new(ChunkedLimits::default());
    let mut out = Vec::new();
    let mut bounds = cuts.to_vec();
    bounds.push(input.len());
    let (mut pos, mut result) = (0usize, Ok(Progress::NeedMore));
    for end in bounds {
        match d.feed(&input[pos..end], &mut out) {
            Err(e) => {
                result = Err(e);
                break;
            }
            Ok((n, p)) => {
                pos += n;
                result = Ok(p);
                if p == Progress::Done {
                    break;
                }
            }
        }
    }
    Decoded {
        out,
        result,
        consumed: (result == Ok(Progress::Done)).then_some(pos),
        trailers: d.trailers().to_vec(),
    }
}

#[test]
fn hostile_differential_every_chunked_fixture_in_every_split() {
    for f in extracted_chunked() {
        let whole = decode(&f.bytes, &[]);
        for c in 0..=f.bytes.len() {
            assert_eq!(decode(&f.bytes, &[c]), whole, "{}: cut {c}", f.name);
        }
        let every: Vec<usize> = (1..f.bytes.len()).collect();
        assert_eq!(decode(&f.bytes, &every), whole, "{}: bytewise", f.name);
    }
}

/// What a session has sent after a prefix is the start of what it sends for the whole input: a
/// truncated input is waited for or refused the way the whole one is, never answered differently.
#[test]
fn hostile_truncate_every_prefix_of_every_fixture_in_the_session() {
    let small = small_limits();
    let all = request_fixtures()
        .into_iter()
        .map(|f| (f, Limits::default()))
        .chain(hdr_fixtures(&small).into_iter().map(|f| (f, small)));
    for (f, l) in all {
        let whole = run(&f.bytes, &[], l, 4096);
        for n in 0..f.bytes.len() {
            let part = run(&f.bytes[..n], &[], l, 4096);
            assert!(
                whole.out.starts_with(&part.out),
                "{}: prefix {n}: {:?}",
                f.name,
                String::from_utf8_lossy(&part.out)
            );
            if part.out.is_empty() {
                assert!(!part.closed, "{}: prefix {n} closed in silence", f.name);
            }
        }
    }
}

#[test]
fn hostile_truncate_a_valid_request_is_waited_for_until_its_last_octet() {
    for f in valid_requests() {
        let n = f.bytes.len();
        for cut in 0..n {
            let part = run(&f.bytes[..cut], &[], Limits::default(), 4096);
            assert_eq!(
                (part.out.len(), part.closed),
                (0, false),
                "{}: {cut}",
                f.name
            );
        }
        let whole = run(&f.bytes, &[], Limits::default(), 4096);
        assert!(!whole.out.is_empty(), "{}", f.name);
    }
}

#[test]
fn hostile_truncate_parse_head_refuses_every_prefix() {
    let limits = Limits::default();
    for f in request_fixtures() {
        for n in 0..f.bytes.len() {
            let part = &f.bytes[..n];
            let result = parse_head(part, &limits);
            if !part.ends_with(b"\r\n\r\n") {
                assert!(result.is_err(), "{}: prefix {n}", f.name);
            }
        }
    }
    for f in valid_requests() {
        let head = f.bytes.strip_prefix(b"\r\n").unwrap_or(&f.bytes);
        assert!(parse_head(head, &limits).is_ok(), "{}", f.name);
    }
}

#[test]
fn hostile_truncate_every_chunked_fixture() {
    for f in extracted_chunked() {
        let whole = decode(&f.bytes, &[]);
        for n in 0..f.bytes.len() {
            let part = decode(&f.bytes[..n], &[]);
            assert!(whole.out.starts_with(&part.out), "{}: {n}", f.name);
            match part.result {
                Ok(Progress::NeedMore) => {}
                // A prefix can only finish or fail where the whole input does.
                other => assert_eq!(other, whole.result, "{}: {n}", f.name),
            }
            if whole.consumed.is_some_and(|c| n < c) {
                assert_eq!(part.result, Ok(Progress::NeedMore), "{}: {n}", f.name);
            }
        }
    }
}

/// The value parsers. A prefix of a valid range, target or authority can itself be valid
/// (`bytes=0-1` begins `bytes=0-10`), so what holds is: no panic, and whatever is accepted is in
/// bounds.
#[test]
fn hostile_truncate_every_prefix_of_the_value_parsers() {
    let ranges = [
        "bytes=0-100",
        "bytes=100-",
        "bytes=-500",
        " bytes = 0-1",
        "bytes= 5-99999999999999999999999",
        "bytes=0-0,1-1",
        "items=1-2",
    ];
    for r in ranges {
        for n in 0..=r.len() {
            for len in [0, 1, 10, 1000, u64::MAX] {
                if let RangeOutcome::Partial { start, end } = evaluate_range(Some(&r[..n]), len) {
                    assert!(start <= end && end < len, "{:?} {len}", &r[..n]);
                }
            }
        }
    }
    let paths = ["/boot/a%2eefi", "/a/b/c.d", "/x%20y/z", "/../%2e%2e/x%00"];
    for p in paths {
        for n in 0..=p.len() {
            if let Ok(safe) = sanitize_path(&p[..n]) {
                assert!(safe.to_url_path().len() <= n, "{:?}", &p[..n]);
            }
        }
    }
    let authorities = [
        "example.test:8080",
        "10.0.0.1:65535",
        "[2001:db8::1]:443",
        "h:65536",
    ];
    for a in authorities {
        for n in 0..=a.len() {
            let _ = parse_authority(&a[..n]);
        }
    }
    assert!(parse_authority(authorities[0]).is_ok());
    assert!(parse_authority(authorities[1]).is_ok());
    assert!(parse_authority(authorities[2]).is_ok());
    assert!(parse_authority(authorities[3]).is_err());
    // The date is fixed width, so here every strict prefix is an error.
    for secs in [0, 784_111_777, 253_402_300_799] {
        let date = format_http_date(secs).unwrap();
        for n in 0..date.len() {
            assert!(parse_http_date(&date[..n]).is_err(), "{n}");
        }
        assert_eq!(parse_http_date(&date), Ok(secs));
    }
}

#[test]
fn hostile_truncate_a_valid_chunked_body_is_done_only_at_its_last_octet() {
    for body in [
        &b"0\r\n\r\n"[..],
        b"5\r\nhello\r\n0\r\n\r\n",
        b"3;a=\"b\"\r\nabc\r\nA\r\n0123456789\r\n0;z\r\nX-Sum: 1\r\n\r\n",
    ] {
        for n in 0..body.len() {
            assert_eq!(
                decode(&body[..n], &[]).result,
                Ok(Progress::NeedMore),
                "{n}"
            );
        }
        let whole = decode(body, &[]);
        assert_eq!(whole.result, Ok(Progress::Done));
        assert_eq!(whole.consumed, Some(body.len()));
    }
}
