//! Request content through `Session`: framing (RFC 9112 section 6.3), the chunked coding (section
//! 7.1), `Expect` (RFC 9110 section 10.1.1) and the rule that a connection never returns to the
//! request parser with content unread (RFC 9112 section 9.3 paragraph 7).
//!
//! `/s` is the only file, so a request smuggled out of a body would show as an extra 200.
#![allow(clippy::too_many_lines)] // test code: the fixture tables are long
mod common;

use common::{Resp, SplitMix64, iterations, parse_responses};
use httpkit::{BodyPolicy, ChunkedLimits, Config, Limits, MemoryFiles, Session};

const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
/// The request that follows a body: its 404 cannot be mistaken for anything taken from content.
const NEXT: &str = "GET /nope HTTP/1.1\r\nHost: h\r\n\r\n";
/// A request hidden where content belongs: answered, it would be a 200.
const HIDDEN: &str = "GET /s HTTP/1.1\r\nHost: h\r\n\r\n";

fn limits() -> ChunkedLimits {
    ChunkedLimits {
        max_body: 64,
        ..ChunkedLimits::default()
    }
}

fn drain() -> BodyPolicy {
    BodyPolicy::Drain(limits())
}

fn session_with(cfg: Config, policy: BodyPolicy) -> Session<MemoryFiles> {
    let mut files = MemoryFiles::new();
    files.insert("/s", b"0123456789".to_vec());
    let mut s = Session::new(files, cfg);
    s.set_body_policy(policy);
    s
}

fn session(policy: BodyPolicy) -> Session<MemoryFiles> {
    session_with(Config::default(), policy)
}

fn pull(s: &mut Session<MemoryFiles>, outbuf: usize, out: &mut Vec<u8>) {
    let mut buf = vec![0u8; outbuf];
    while s.has_output() {
        let k = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..k]);
    }
}

/// Feeds one piece, draining output whenever the session stops taking input.
fn push(s: &mut Session<MemoryFiles>, mut piece: &[u8], outbuf: usize, out: &mut Vec<u8>) {
    while !piece.is_empty() {
        let n = s.feed(piece);
        piece = &piece[n..];
        assert!(
            n > 0 || s.has_output(),
            "stalled: nothing taken, nothing to send"
        );
        pull(s, outbuf, out);
    }
}

/// Feeds `input` cut at the offsets in `cuts` (ascending).
fn run_cut(input: &[u8], policy: BodyPolicy, cuts: &[usize], outbuf: usize) -> (Vec<u8>, bool) {
    let mut s = session(policy);
    let mut out = Vec::new();
    let mut from = 0;
    for &to in cuts.iter().chain([input.len()].iter()) {
        push(&mut s, &input[from..to], outbuf, &mut out);
        from = to;
    }
    (out, s.should_close())
}

fn run(input: &[u8], policy: BodyPolicy) -> (Vec<u8>, bool) {
    run_cut(input, policy, &[], 4096)
}

fn statuses(rs: &[Resp]) -> Vec<u16> {
    rs.iter().map(|r| r.status).collect()
}

/// Runs `input` and checks the statuses and whether the connection closes.
#[track_caller]
fn expect_with(input: &[u8], policy: BodyPolicy, want: &[u16], closed: bool) -> Vec<Resp> {
    let (out, got_closed) = run(input, policy);
    let rs = parse_responses(&out, &[]);
    let text = String::from_utf8_lossy(input);
    assert_eq!(statuses(&rs), want, "{text:?}");
    assert_eq!(got_closed, closed, "close: {text:?}");
    if closed {
        assert_eq!(
            rs.last().unwrap().header("Connection"),
            Some("close"),
            "{text:?}"
        );
    }
    rs
}

#[track_caller]
fn expect(input: &str, want: &[u16], closed: bool) -> Vec<Resp> {
    expect_with(input.as_bytes(), drain(), want, closed)
}

fn head(method: &str, path: &str, fields: &str) -> String {
    format!("{method} {path} HTTP/1.1\r\nHost: h\r\n{fields}\r\n")
}

fn with_length(method: &str, extra: &str, body: &str) -> String {
    let fields = format!("{extra}Content-Length: {}\r\n", body.len());
    format!("{}{body}", head(method, "/s", &fields))
}

fn chunked(method: &str, extra: &str, wire: &str) -> String {
    let fields = format!("{extra}Transfer-Encoding: chunked\r\n");
    format!("{}{wire}", head(method, "/s", &fields))
}

/// A chunked body whose data, extensions and trailer all look like something else.
fn tricky_chunks() -> String {
    format!(
        "{:x};a=b;c=\"d;\\\"e\"\r\n{HIDDEN}\r\n3\r\n\n\r\n\r\n0;z\r\nGET: /s\r\nContent-Length: 9\r\n\r\n",
        HIDDEN.len()
    )
}

struct Fixture {
    name: &'static str,
    input: String,
    want: &'static [u16],
    closed: bool,
    /// Which responses answer HEAD.
    heads: &'static [bool],
}

fn fx(name: &'static str, input: String, want: &'static [u16], closed: bool) -> Fixture {
    Fixture {
        name,
        input,
        want,
        closed,
        heads: &[],
    }
}

fn fixtures() -> Vec<Fixture> {
    let over = "x".repeat(65);
    let expect = "Expect: 100-continue\r\n";
    let mut all = vec![
        fx(
            "body_cl then next",
            with_length("GET", "", "hello") + NEXT,
            &[200, 404],
            false,
        ),
        fx(
            "smug_head_get_body hidden request as CL content",
            with_length("GET", "", HIDDEN) + NEXT,
            &[200, 404],
            false,
        ),
        fx(
            "body_te_chunked hidden request as chunk data",
            chunked("GET", "", &tricky_chunks()) + NEXT,
            &[200, 404],
            false,
        ),
        fx(
            "empty chunked body",
            chunked("GET", "", "0\r\n\r\n") + NEXT,
            &[200, 404],
            false,
        ),
        fx(
            "extra CRLF after a body",
            with_length("GET", "", "abc") + "\r\n" + NEXT,
            &[200, 404],
            false,
        ),
        fx(
            "404 with a body keeps the connection",
            head("GET", "/nope", "Content-Length: 3\r\n") + "abc" + NEXT,
            &[404, 404],
            false,
        ),
        fx(
            "HTTP/1.0 keep-alive with a body",
            "GET /s HTTP/1.0\r\nConnection: keep-alive\r\nContent-Length: 3\r\n\r\nabc".to_owned()
                + NEXT,
            &[200, 404],
            false,
        ),
        fx(
            "Connection: close is honoured after the body",
            with_length("GET", "Connection: close\r\n", "abc") + NEXT,
            &[200],
            true,
        ),
        fx(
            "body_refused CL over the limit",
            with_length("GET", "", &over) + NEXT,
            &[413],
            true,
        ),
        fx(
            "body_stream chunked over the limit",
            chunked("GET", "", &format!("41\r\n{over}\r\n0\r\n\r\n")) + NEXT,
            &[413],
            true,
        ),
        fx(
            "smug_chunk_size bad size",
            chunked("GET", "", "z\r\n") + NEXT,
            &[400],
            true,
        ),
        fx(
            "smug_chunk_framing data not followed by CRLF",
            chunked("GET", "", "1\r\nxy\r\n0\r\n\r\n") + NEXT,
            &[400],
            true,
        ),
        fx(
            "smug_chunk_framing bare LF",
            chunked("GET", "", "1\nx\r\n0\r\n\r\n") + NEXT,
            &[400],
            true,
        ),
        fx(
            "body_te_cl",
            chunked("GET", "Content-Length: 5\r\n", "0\r\n\r\n") + NEXT,
            &[400],
            true,
        ),
        fx(
            "body_te_http10",
            "GET /s HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_owned() + NEXT,
            &[400],
            true,
        ),
        fx(
            "body_te_reject other coding",
            head("GET", "/s", "Transfer-Encoding: gzip, chunked\r\n") + "0\r\n\r\n" + NEXT,
            &[501],
            true,
        ),
        fx(
            "body_te_not_final",
            head("GET", "/s", "Transfer-Encoding: chunked, gzip\r\n") + "0\r\n\r\n" + NEXT,
            &[400],
            true,
        ),
        fx(
            "resp_interim with CL",
            with_length("GET", expect, "hello") + NEXT,
            &[100, 200, 404],
            false,
        ),
        fx(
            "resp_interim with chunked",
            chunked("GET", expect, "2\r\nhi\r\n0\r\n\r\n") + NEXT,
            &[100, 200, 404],
            false,
        ),
        fx(
            "conn_expect unknown without a body",
            head("GET", "/s", "Expect: magic\r\n") + NEXT,
            &[417, 404],
            false,
        ),
        fx(
            "conn_expect unknown with a body",
            with_length("GET", "Expect: magic\r\n", HIDDEN) + NEXT,
            &[417],
            true,
        ),
        fx(
            "Expect and over the limit",
            with_length("GET", expect, &over) + NEXT,
            &[413],
            true,
        ),
        fx(
            "Expect and a refused target",
            head("GET", "/..", &format!("{expect}Content-Length: 3\r\n")) + "abc" + NEXT,
            &[400],
            true,
        ),
        fx(
            "an unserved method is refused from the request line",
            with_length("POST", expect, HIDDEN) + NEXT,
            &[405],
            true,
        ),
    ];
    let mut head_body = fx(
        "smug_head_get_body HEAD with content",
        with_length("HEAD", "", HIDDEN) + NEXT,
        &[200, 404],
        false,
    );
    head_body.heads = &[true];
    all.push(head_body);
    all
}

fn check(f: &Fixture, out: &[u8], closed: bool) {
    let rs = parse_responses(out, f.heads);
    assert_eq!(statuses(&rs), f.want, "{}", f.name);
    assert_eq!(closed, f.closed, "{}", f.name);
}

#[test]
fn fixtures_are_answered_as_stated() {
    for f in fixtures() {
        let (out, closed) = run(f.input.as_bytes(), drain());
        check(&f, &out, closed);
    }
}

#[test]
fn hostile_differential_every_split_of_every_body_fixture_is_identical() {
    for f in fixtures() {
        let input = f.input.as_bytes();
        let whole = run(input, drain());
        check(&f, &whole.0, whole.1);
        for a in 0..=input.len() {
            assert_eq!(
                run_cut(input, drain(), &[a], 4096),
                whole,
                "{} at {a}",
                f.name
            );
            for b in a..=input.len() {
                let got = run_cut(input, drain(), &[a, b], 4096);
                assert_eq!(got, whole, "{} at {a},{b}", f.name);
            }
        }
        let every: Vec<usize> = (1..input.len()).collect();
        for outbuf in [1usize, 7, 26, 4096] {
            let got = run_cut(input, drain(), &every, outbuf);
            assert_eq!(got, whole, "{} a byte at a time, outbuf {outbuf}", f.name);
            assert_eq!(run_cut(input, drain(), &[], outbuf), whole, "{}", f.name);
        }
    }
}

#[test]
fn hostile_fuzz_mutated_bodies_never_depend_on_the_split() {
    let all = fixtures();
    let mut rng = SplitMix64(0x00B0_D1E5);
    for i in 0..iterations(20_000) {
        let pick = usize::try_from(rng.below(all.len() as u64)).unwrap();
        let mut input = all[pick].input.clone().into_bytes();
        for _ in 0..=rng.below(3) {
            let at = usize::try_from(rng.below(input.len() as u64)).unwrap();
            let pool = b"\r\n ;,=\":0123456789afx\0\xff";
            let byte = pool[usize::try_from(rng.below(pool.len() as u64)).unwrap()];
            match rng.below(3) {
                0 => input[at] = byte,
                1 => input.insert(at, byte),
                _ => {
                    input.remove(at);
                }
            }
        }
        let whole = run(&input, drain());
        let cut = usize::try_from(rng.below(input.len() as u64)).unwrap();
        assert_eq!(run_cut(&input, drain(), &[cut], 3), whole, "iteration {i}");
    }
}

#[test]
fn default_policy_is_byte_for_byte_what_0_1_0_sent() {
    let refusal = |status: &str| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=us-ascii\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{status}\n",
            status.len() + 1
        )
        .into_bytes()
    };
    let cases = [
        (with_length("GET", "", "hello"), "400 Bad Request"),
        (
            with_length("GET", "Expect: 100-continue\r\n", "hello"),
            "400 Bad Request",
        ),
        (
            with_length("GET", "Expect: magic\r\n", "hello"),
            "400 Bad Request",
        ),
        (chunked("GET", "", "0\r\n\r\n"), "501 Not Implemented"),
        (
            head("GET", "/s", "Transfer-Encoding: gzip\r\n"),
            // One departure from 0.1.0, a fix: RFC 9112 6.3 item 4 makes this a MUST 400.
            "400 Bad Request",
        ),
        (
            chunked("GET", "Content-Length: 0\r\n", "0\r\n\r\n"),
            "400 Bad Request",
        ),
        (
            head("GET", "/s", "Content-Length: 18446744073709551616\r\n"),
            "400 Bad Request",
        ),
    ];
    for (input, status) in &cases {
        let input = format!("{input}{NEXT}");
        let mut untouched = Session::new(MemoryFiles::new(), Config::default());
        let mut out = Vec::new();
        push(&mut untouched, input.as_bytes(), 4096, &mut out);
        assert_eq!(out, refusal(status), "{input:?}");
        assert!(untouched.should_close());
        // Setting the default explicitly is the same thing.
        let got = run(input.as_bytes(), BodyPolicy::default());
        assert_eq!(got, (refusal(status), true), "{input:?}");
    }
    // Expect is not looked at.
    let input = head("GET", "/s", "Expect: magic\r\n");
    expect_with(input.as_bytes(), BodyPolicy::Refuse, &[200], false);
}

#[test]
fn a_policy_change_applies_to_the_next_head_only() {
    let input = with_length("GET", "", "hello");
    let (first, rest) = input.split_at(input.len() - 2);
    let mut s = session(drain());
    let mut out = Vec::new();
    push(&mut s, first.as_bytes(), 4096, &mut out);
    s.set_body_policy(BodyPolicy::Refuse);
    push(&mut s, rest.as_bytes(), 4096, &mut out);
    assert_eq!(statuses(&parse_responses(&out, &[])), [200]);
    out.clear();
    push(&mut s, input.as_bytes(), 4096, &mut out);
    assert_eq!(statuses(&parse_responses(&out, &[])), [400]);
    assert!(s.should_close());
}

#[test]
fn body_incomplete_waits_and_answers_only_a_whole_body() {
    let expect = "Expect: 100-continue\r\n";
    let cases = [
        (with_length("GET", "", "hello"), 5, false),
        (with_length("HEAD", "", "hello"), 5, false),
        (with_length("GET", expect, "hello"), 5, true),
        (
            chunked("GET", "", "5;e\r\nhello\r\n0\r\nA: b\r\n\r\n"),
            23,
            false,
        ),
        (chunked("GET", expect, "0\r\n\r\n"), 5, true),
    ];
    for (input, body_len, interim) in cases {
        let input = input.as_bytes();
        for cut in input.len() - body_len..input.len() {
            let mut s = session(drain());
            let mut out = Vec::new();
            push(&mut s, &input[..cut], 4096, &mut out);
            let want: &[u8] = if interim { CONTINUE } else { b"" };
            assert_eq!(out, want, "cut {cut}");
            assert!(!s.has_output() && !s.should_close(), "cut {cut}");
            push(&mut s, &input[cut..], 4096, &mut out);
            assert!(out.len() > want.len(), "cut {cut}");
        }
    }
}

#[test]
fn body_cl_max_body_is_inclusive() {
    let at = BodyPolicy::Drain(ChunkedLimits {
        max_body: 8,
        ..limits()
    });
    let ok = with_length("GET", "", "12345678") + NEXT;
    expect_with(ok.as_bytes(), at, &[200, 404], false);
    let over = with_length("GET", "", "123456789") + NEXT;
    let (out, _) = run(over.as_bytes(), at);
    assert_eq!(
        out,
        b"HTTP/1.1 413 Content Too Large\r\nContent-Type: text/plain; charset=us-ascii\r\nContent-Length: 22\r\nConnection: close\r\n\r\n413 Content Too Large\n"
    );
    // Refused on the declared length alone.
    let declared = head("GET", "/s", "Content-Length: 9\r\n");
    expect_with(declared.as_bytes(), at, &[413], true);
    // Zero is no content, whatever the limit; so is a list of zeros.
    let none = BodyPolicy::Drain(ChunkedLimits {
        max_body: 0,
        ..limits()
    });
    let zero = head("GET", "/s", "Content-Length: 0, 00\r\n") + NEXT;
    expect_with(zero.as_bytes(), none, &[200, 404], false);
}

#[test]
fn smug_cl_forms_under_drain() {
    // A list of identical values is that value (RFC 9112 section 6.3 item 5).
    let list = head(
        "GET",
        "/s",
        "Content-Length: 3, 003\r\nContent-Length: 3\r\n",
    ) + "abc"
        + NEXT;
    expect(&list, &[200, 404], false);
    for value in [
        "",
        "+3",
        "-3",
        "0x3",
        "3 3",
        "3,",
        "3.0",
        "3, 4",
        "18446744073709551616",
    ] {
        let fields = format!("Content-Length: {value}\r\n");
        expect(&(head("GET", "/s", &fields) + "abc" + NEXT), &[400], true);
    }
    // Even with no limit at all, a length that does not fit 64 bits is never rounded down.
    let open = BodyPolicy::Drain(ChunkedLimits {
        max_body: u64::MAX,
        ..limits()
    });
    let huge = head("GET", "/s", "Content-Length: 18446744073709551616\r\n");
    expect_with(huge.as_bytes(), open, &[400], true);
    let most = head("GET", "/s", "Content-Length: 18446744073709551615\r\n") + NEXT;
    assert_eq!(run(most.as_bytes(), open), (Vec::new(), false));
}

#[test]
fn smug_te_obfuscation_and_dup() {
    let cases: &[(&str, u16)] = &[
        ("Transfer-Encoding: chunked\r\n", 200),
        ("transfer-ENCODING: CHUNKED\r\n", 200),
        ("Transfer-Encoding: Chunked\t\r\n", 200),
        ("Transfer-Encoding: , chunked ,\r\n", 200),
        ("Transfer-Encoding: \r\nTransfer-Encoding: chunked\r\n", 200),
        ("Transfer-Encoding: gzip, chunked\r\n", 501),
        ("Transfer-Encoding: gzip;level=1, chunked\r\n", 501),
        (
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n",
            501,
        ),
        (
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: gzip\r\n",
            400,
        ),
        (
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n",
            400,
        ),
        ("Transfer-Encoding: chunked, chunked\r\n", 400),
        ("Transfer-Encoding: CHUNKED;q=1, chunked\r\n", 400),
        ("Transfer-Encoding: chunked ; q=1, chunked\r\n", 400),
        ("Transfer-Encoding: chunked, gzip\r\n", 400),
        ("Transfer-Encoding: gzip\r\n", 400),
        ("Transfer-Encoding: xchunked\r\n", 400),
        ("Transfer-Encoding: chunked;q=1\r\n", 400),
        ("Transfer-Encoding: chunked x\r\n", 400),
        ("Transfer-Encoding: \"chunked\"\r\n", 400),
        ("Transfer-Encoding: \r\n", 400),
        ("Transfer-Encoding: ,\r\n", 400),
        ("Transfer-Encoding : chunked\r\n", 400),
        ("Transfer-Encoding: chunked\0\r\n", 400),
        ("Transfer-Encoding: chunked\r\r\n", 400),
        ("Transfer-Encoding:\r\n chunked\r\n", 400),
    ];
    for &(fields, status) in cases {
        let input = head("GET", "/s", fields) + "0\r\n\r\n" + NEXT;
        if status == 200 {
            expect(&input, &[200, 404], false);
        } else {
            expect(&input, &[status], true);
        }
    }
}

#[test]
fn hdr_chunk_limits_are_inclusive_and_answer_413() {
    let d = ChunkedLimits::default();
    // wire, the limits that just fit it, the limits one short of it
    let cases = [
        (
            "4\r\nabcd\r\n4\r\nefgh\r\n0\r\n\r\n",
            ChunkedLimits { max_body: 8, ..d },
            ChunkedLimits { max_body: 7, ..d },
        ),
        (
            "1;aaaa\r\nx\r\n0\r\n\r\n",
            ChunkedLimits {
                max_size_line: 6,
                ..d
            },
            ChunkedLimits {
                max_size_line: 5,
                ..d
            },
        ),
        (
            "1;a=bb\r\nx\r\n0\r\n\r\n",
            ChunkedLimits {
                max_chunk_ext_total: 5,
                ..d
            },
            ChunkedLimits {
                max_chunk_ext_total: 4,
                ..d
            },
        ),
        (
            "0\r\nA: b\r\n\r\n",
            ChunkedLimits {
                max_trailer_total: 6,
                ..d
            },
            ChunkedLimits {
                max_trailer_total: 5,
                ..d
            },
        ),
        (
            "0\r\nA: b\r\nC: d\r\n\r\n",
            ChunkedLimits {
                max_trailer_fields: 2,
                ..d
            },
            ChunkedLimits {
                max_trailer_fields: 1,
                ..d
            },
        ),
        (
            "1\r\nx\r\n0\r\n\r\n",
            ChunkedLimits {
                max_chunk_overhead: 10,
                ..d
            },
            ChunkedLimits {
                max_chunk_overhead: 9,
                ..d
            },
        ),
    ];
    for (wire, fits, short) in cases {
        let input = chunked("GET", "", wire) + NEXT;
        expect_with(
            input.as_bytes(),
            BodyPolicy::Drain(fits),
            &[200, 404],
            false,
        );
        expect_with(input.as_bytes(), BodyPolicy::Drain(short), &[413], true);
    }
}

#[test]
fn resp_interim_is_sent_before_any_content_and_carries_no_date() {
    let fields = "Expect: 100-continue\r\nContent-Length: 5\r\n";
    let mut s = session(drain());
    s.set_time(Some(0));
    let mut out = Vec::new();
    push(&mut s, head("GET", "/s", fields).as_bytes(), 4096, &mut out);
    assert_eq!(out, CONTINUE);
    push(&mut s, b"hello", 4096, &mut out);
    let rs = parse_responses(&out, &[]);
    assert_eq!(statuses(&rs), [100, 200]);
    assert_eq!(rs[0].headers.len(), 0);
    assert!(rs[1].header("Date").is_some());
}

#[test]
fn conn_expect_values() {
    let body = |fields: &str| with_length("GET", fields, "abc") + NEXT;
    let interim: &[u16] = &[100, 200, 404];
    for fields in [
        "Expect: 100-continue\r\n",
        "EXPECT: 100-CONTINUE\r\n",
        "Expect: , 100-continue ,\t100-continue\r\n",
        "Expect: \r\nExpect: 100-continue\r\n",
    ] {
        expect(&body(fields), interim, false);
    }
    expect(&body("Expect: \r\n"), &[200, 404], false);
    for fields in [
        "Expect: 100-continue, magic\r\n",
        "Expect: magic, 100-continue\r\n",
        "Expect: 100-continue\r\nExpect: magic\r\n",
        "Expect: 100-continue=1\r\n",
        "Expect: 100\r\n",
    ] {
        let rs = expect(&body(fields), &[417], true);
        assert_eq!(rs[0].body, b"417 Expectation Failed\n");
    }
    // Without content there is nothing to continue with.
    for fields in ["", "Content-Length: 0\r\n"] {
        let fields = format!("Expect: 100-continue\r\n{fields}");
        expect(&(head("GET", "/s", &fields) + NEXT), &[200, 404], false);
    }
    // 417 honours a requested close.
    let fields = "Expect: magic\r\nConnection: close\r\n";
    expect(&(head("GET", "/s", fields) + NEXT), &[417], true);
    // HTTP/1.0: both kinds are ignored, and no 1xx is ever sent (RFC 9110 section 15.2).
    for value in ["100-continue", "magic"] {
        let input = format!("GET /s HTTP/1.0\r\nExpect: {value}\r\nContent-Length: 3\r\n\r\nabc");
        expect(&input, &[200], true);
    }
}

#[test]
fn refusals_of_head_have_no_content() {
    let cases = [
        (with_length("HEAD", "", &"x".repeat(65)), 413),
        (with_length("HEAD", "Expect: magic\r\n", "abc"), 417),
        (head("HEAD", "/s", "Expect: magic\r\n"), 417),
        (head("HEAD", "/s", "Transfer-Encoding: gzip\r\n"), 400),
        (chunked("HEAD", "", "z\r\n"), 400),
        (chunked("HEAD", "", "41\r\n"), 413),
    ];
    for (input, status) in cases {
        let (out, _) = run(input.as_bytes(), drain());
        assert!(out.ends_with(b"\r\n\r\n"), "{input:?}");
        assert_eq!(statuses(&parse_responses(&out, &[true])), [status]);
    }
}

#[test]
fn smug_after_error_nothing_more_is_read() {
    for input in [
        chunked("GET", "", "z\r\n"),
        with_length("GET", "", &"x".repeat(65)),
        head("GET", "/s", "Transfer-Encoding: gzip\r\n"),
    ] {
        let mut s = session(drain());
        assert_eq!(s.feed(input.as_bytes()), input.len());
        // Before the answer is written, and after it.
        assert_eq!(s.feed(NEXT.as_bytes()), NEXT.len());
        let mut out = Vec::new();
        pull(&mut s, 4096, &mut out);
        assert_eq!(parse_responses(&out, &[]).len(), 1);
        assert_eq!(s.feed(NEXT.as_bytes()), NEXT.len());
        assert!(!s.has_output() && s.should_close());
    }
}

fn small_head() -> Config {
    Config {
        limits: Limits {
            max_head: 128,
            ..Limits::default()
        },
        ..Config::default()
    }
}

#[test]
fn body_stream_takes_a_large_body_in_bounded_pieces() {
    let policy = BodyPolicy::Drain(ChunkedLimits::default());
    let by_length = with_length("GET", "", &"x".repeat(100_000));
    let data = format!("186a0\r\n{}\r\n0\r\n\r\n", "x".repeat(100_000));
    for input in [by_length, chunked("GET", "", &data)] {
        let input = input + NEXT;
        let mut s = session_with(small_head(), policy);
        let mut rest = input.as_bytes();
        let mut out = Vec::new();
        while !rest.is_empty() {
            let n = s.feed(rest);
            assert!(n <= 129, "{n} taken at once");
            assert!(n > 0 || s.has_output(), "stalled");
            rest = &rest[n..];
            pull(&mut s, 4096, &mut out);
        }
        assert_eq!(statuses(&parse_responses(&out, &[])), [200, 404]);
    }
}

#[test]
fn conn_order_back_pressure_holds_around_a_body() {
    // While the 100 is unsent, at most one buffer of content is taken.
    let fields = "Expect: 100-continue\r\nContent-Length: 60\r\n";
    let first = head("GET", "/s", fields);
    let mut s = session_with(small_head(), drain());
    assert_eq!(s.feed(first.as_bytes()), first.len());
    let flood = "x".repeat(1000);
    assert_eq!(s.feed(flood.as_bytes()), 129);
    assert_eq!(s.feed(flood.as_bytes()), 0);
    let mut out = Vec::new();
    let mut buf = [0u8; 25];
    let n = s.poll_transmit(&mut buf).unwrap();
    assert_eq!(&buf[..n], CONTINUE);
    // The buffered content has been consumed and the request answered; what followed it waits.
    assert!(s.has_output());
    assert_eq!(s.feed(flood.as_bytes()), 60);
    pull(&mut s, 4096, &mut out);
    assert_eq!(parse_responses(&out, &[])[0].status, 200);
}

/// A directory target is refused from the head alone, so its content is never read and the
/// connection must close (RFC 9112 section 9.3, paragraph 7).
#[test]
fn a_directory_refused_before_100_continue_closes_and_never_parses_the_content() {
    let hidden = "GET /hidden HTTP/1.1\r\nHost: h\r\n\r\n";
    let input = format!(
        "GET /boot/ HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n{hidden}",
        hidden.len()
    );
    let mut session =
        httpkit::Session::new(httpkit::MemoryFiles::new(), httpkit::Config::default());
    session.set_body_policy(httpkit::BodyPolicy::Drain(httpkit::ChunkedLimits::default()));
    let mut out = Vec::new();
    let mut buf = [0; 64];
    let mut rest = input.as_bytes();
    while !rest.is_empty() {
        rest = &rest[session.feed(rest)..];
        while session.has_output() {
            let n = session.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
    }
    let out = String::from_utf8(out).unwrap();
    assert!(out.starts_with("HTTP/1.1 404 Not Found\r\n"), "{out}");
    assert!(out.contains("\r\nConnection: close\r\n"), "{out}");
    assert_eq!(out.matches("HTTP/1.1 ").count(), 1, "{out}");
    assert!(session.should_close());
}
