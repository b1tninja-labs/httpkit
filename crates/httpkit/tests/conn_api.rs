//! `conn.api`, `body.stream`, `body.incomplete`, `conn.tls.seam` and the `conn` half of
//! `conn.expect`, over the public API of `httpkit::conn`.
#![allow(missing_docs)]
// The generator's numbers are reduced below small bounds before they are cast.
#![allow(clippy::cast_possible_truncation)]

mod common;

use core::time::Duration;

use common::{SplitMix64, iterations, parse_responses};
use httpkit::conn::{
    ConnConfig, Connection, Event, Failure, RequestContent, RequestHead, Response, SendError,
    Transport,
};
use httpkit::{
    BodyPolicy, ChunkedError, ChunkedLimits, CloseReason, CloseStage, Config, DeadlineKind, Limits,
    MemoryFiles, ParseError, Session, Timeouts, parse_head, sanitize_path,
};

fn plain() -> Connection {
    Connection::new(ConnConfig::default(), Transport::Plain)
}

fn with(change: impl FnOnce(&mut ConnConfig)) -> Connection {
    let mut cfg = ConnConfig::default();
    change(&mut cfg);
    Connection::new(cfg, Transport::Plain)
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// An owned copy of an [`Event`].
#[derive(Debug, PartialEq, Eq)]
enum Ev {
    Head(Box<RequestHead>),
    Body(Vec<u8>),
    End(Vec<(String, String)>),
    Failed(Failure),
}

fn next<P>(c: &mut Connection<P>) -> Option<Ev> {
    Some(match c.poll_event()? {
        Event::Head(h) => Ev::Head(h),
        Event::Body(b) => {
            assert!(!b.is_empty(), "an empty piece");
            Ev::Body(b.to_vec())
        }
        Event::End(t) => Ev::End(t.into_iter().map(|f| (f.name, f.value)).collect()),
        Event::Failed(f) => Ev::Failed(f),
        other => panic!("{other:?}"),
    })
}

fn head<P>(c: &mut Connection<P>) -> RequestHead {
    match next(c) {
        Some(Ev::Head(h)) => *h,
        other => panic!("no head: {other:?}"),
    }
}

fn output<P>(c: &mut Connection<P>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 97];
    loop {
        let n = c.poll_transmit(&mut buf);
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn text<P>(c: &mut Connection<P>) -> String {
    String::from_utf8(output(c)).unwrap()
}

fn feed<P>(c: &mut Connection<P>, bytes: &[u8]) {
    assert_eq!(c.feed(bytes), bytes.len(), "the input did not fit");
}

/// What one run of a connection showed, with the pieces of each content joined.
#[derive(Debug, Default, PartialEq, Eq)]
struct Trace {
    /// Method, path, content.
    requests: Vec<(String, String, Vec<u8>)>,
    ended: usize,
    failures: Vec<Failure>,
    output: Vec<u8>,
    close: bool,
}

/// The program: answers each request at its end with the method and the content. Input arrives in
/// pieces of `sizes`, output leaves through a buffer of `outbuf`, and the peer closes at the end.
fn run(mut c: Connection, input: &[u8], sizes: &mut dyn FnMut() -> usize, outbuf: usize) -> Trace {
    let mut t = Trace::default();
    let mut buf = vec![0u8; outbuf];
    let mut pos = 0;
    let mut eof = false;
    let mut guard = 0u32;
    loop {
        guard += 1;
        assert!(guard < 10_000, "no progress");
        let mut progress = false;
        if pos < input.len() {
            let end = pos.saturating_add(sizes().max(1)).min(input.len());
            let n = c.feed(&input[pos..end]);
            pos += n;
            progress = n > 0;
        }
        while let Some(event) = c.poll_event() {
            progress = true;
            guard += 1;
            assert!(guard < 10_000, "events without end");
            match event {
                Event::Head(h) => {
                    t.requests
                        .push((h.method.clone(), h.path.clone(), Vec::new()));
                }
                Event::Body(b) => t.requests.last_mut().unwrap().2.extend_from_slice(b),
                Event::End(_) => {
                    t.ended += 1;
                    let (method, _, content) = t.requests.last().unwrap();
                    let mut body = method.clone().into_bytes();
                    body.push(b' ');
                    body.extend_from_slice(content);
                    c.respond(Response::new(200).body(body)).unwrap();
                }
                Event::Failed(f) => t.failures.push(f),
                other => panic!("{other:?}"),
            }
        }
        loop {
            let n = c.poll_transmit(&mut buf);
            if n == 0 {
                break;
            }
            progress = true;
            t.output.extend_from_slice(&buf[..n]);
        }
        if !progress && pos == input.len() {
            if eof {
                break;
            }
            eof = true;
            c.peer_closed();
        }
        assert!(progress || pos == input.len(), "wedged at {pos}");
    }
    t.close = c.should_close();
    t
}

fn whole(input: &[u8]) -> Trace {
    run(plain(), input, &mut || usize::MAX, 4096)
}

/// Requests of every shape of content, each followed by another that must be read as itself.
fn fixtures() -> Vec<Vec<u8>> {
    let after = "GET /after HTTP/1.1\r\nHost: h\r\n\r\n";
    let post = |fields: &str, body: &str| {
        format!("POST /enroll HTTP/1.1\r\nHost: h\r\n{fields}\r\n{body}{after}").into_bytes()
    };
    vec![
        post("Content-Length: 5\r\n", "hello"),
        post("Content-Length: 0\r\n", ""),
        // Content that looks like a request is content.
        post("Content-Length: 26\r\n", "GET /x HTTP/1.1\r\nHost: h\r\n"),
        post(
            "Transfer-Encoding: chunked\r\n",
            "5\r\nhello\r\n1;a=b\r\n!\r\n0\r\nT: v\r\n\r\n",
        ),
        post("Expect: 100-continue\r\nContent-Length: 3\r\n", "abc"),
        post("Expect: 100-continue\r\nContent-Length: 0\r\n", ""),
        post("Expect: something\r\n", ""),
        post("Expect: something\r\nContent-Length: 3\r\n", "abc"),
        post("Transfer-Encoding: chunked\r\n", "3\r\nabcXX"),
        post("Transfer-Encoding: chunked\r\n", "zz\r\n"),
        post("Transfer-Encoding: gzip\r\n", "abc"),
        post(
            "Content-Length: 3\r\nTransfer-Encoding: chunked\r\n",
            "0\r\n\r\n",
        ),
        post("Content-Length: 99999999999999999999\r\n", ""),
        // Cut short by the close.
        b"POST /e HTTP/1.1\r\nHost: h\r\nContent-Length: 50\r\n\r\nshort".to_vec(),
        b"POST /e HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel".to_vec(),
        b"POST /e HTTP/1.1\r\nHost: h\r\nContent-Le".to_vec(),
        b"HEAD /a HTTP/1.1\r\nHost: h\r\n\r\nPUT /b HTTP/1.0\r\nContent-Length: 2\r\n\r\nok"
            .to_vec(),
        b"\r\nDELETE /c HTTP/1.1\r\nHost: h\r\n\r\n\r\nOPTIONS /d HTTP/1.1\r\nHost: h\r\n\r\n"
            .to_vec(),
        b"CONNECT /x HTTP/1.1\r\nHost: h\r\n\r\n".to_vec(),
        b"POST /a HTTP/1.1\nHost: h\n\n".to_vec(),
    ]
}

#[test]
fn conn_api_any_method_is_delivered_with_its_head_and_answered_by_the_program() {
    for method in [
        "GET", "POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "REPORT", "get",
    ] {
        let mut c = plain();
        let wire = format!(
            "{method} /a%20b?q=1 HTTP/1.1\r\nHost: example:81\r\nX-Two: a\r\nx-two: b\r\n\r\n"
        );
        feed(&mut c, wire.as_bytes());
        let h = head(&mut c);
        assert_eq!(h.method, method);
        assert_eq!(
            (h.path.as_str(), h.query.as_deref()),
            ("/a%20b", Some("q=1"))
        );
        assert_eq!(h.authority.as_ref().unwrap().port, Some(81));
        assert_eq!((h.header("x-two"), h.header_count("x-two")), (Some("a"), 2));
        assert_eq!(h.content, RequestContent::Empty);
        assert!(h.persistent && !h.expects_continue);
        assert_eq!(next(&mut c), Some(Ev::End(Vec::new())));
        assert_eq!(next(&mut c), None);
        assert_eq!(c.next_deadline(), None);
        c.respond(
            Response::new(201)
                .header("X-Id", "7")
                .body(b"made".to_vec()),
        )
        .unwrap();
        assert_eq!(
            text(&mut c),
            "HTTP/1.1 201 Created\r\nX-Id: 7\r\nContent-Length: 4\r\n\r\nmade"
        );
        assert!(!c.should_close());
        assert_eq!(c.close_stage(), CloseStage::Open);
    }
}

#[test]
fn conn_api_refuses_connect_and_what_the_head_parser_refuses() {
    for (wire, status, error) in [
        (
            "CONNECT /x HTTP/1.1\r\nHost: h\r\n\r\n",
            501,
            ParseError::MethodNotImplemented,
        ),
        (
            "CONNECT h:443 HTTP/1.1\r\nHost: h\r\n\r\n",
            501,
            ParseError::MethodNotImplemented,
        ),
        (
            "P(ST / HTTP/1.1\r\nHost: h\r\n\r\n",
            400,
            ParseError::BadMethod,
        ),
        ("POST / HTTP/1.1\r\n\r\n", 400, ParseError::BadHost),
    ] {
        let mut c = plain();
        feed(&mut c, wire.as_bytes());
        let Some(Ev::Failed(f)) = next(&mut c) else {
            panic!("{wire}");
        };
        assert_eq!(
            (f, f.status()),
            (Failure::Head(error), Some(status)),
            "{wire}"
        );
        assert_eq!(
            c.respond(Response::new(200)),
            Err(SendError::NoRequest),
            "{wire}"
        );
        let r = parse_responses(&output(&mut c), &[]);
        assert_eq!((r.len(), r[0].status), (1, status), "{wire}");
        assert_eq!(r[0].header("Connection"), Some("close"));
        assert!(c.should_close());
        assert_eq!(next(&mut c), None);
    }
}

#[test]
fn conn_api_options_asterisk_is_delivered_to_the_program() {
    for (wire, host) in [
        ("OPTIONS * HTTP/1.1\r\nHost: h:81\r\n\r\n", Some(Some(81))),
        ("OPTIONS * HTTP/1.0\r\n\r\n", None),
    ] {
        let mut c = plain();
        feed(&mut c, wire.as_bytes());
        let h = head(&mut c);
        assert_eq!(
            (h.method.as_str(), h.path.as_str(), h.query.as_deref()),
            ("OPTIONS", "*", None)
        );
        assert_eq!(h.authority.map(|a| a.port), host, "{wire}");
        assert!(sanitize_path(&h.path).is_err());
        assert_eq!(next(&mut c), Some(Ev::End(Vec::new())));
        c.respond(Response::new(204).header("Allow", "GET, OPTIONS"))
            .unwrap();
        assert_eq!(
            text(&mut c),
            "HTTP/1.1 204 No Content\r\nAllow: GET, OPTIONS\r\n\
             "
            .to_owned()
                + if host.is_none() {
                    "Connection: close\r\n\r\n"
                } else {
                    "\r\n"
                }
        );
    }
}

/// RFC 9110 section 4.2.3: an empty path is "/" only when the target is not that of an `OPTIONS`;
/// RFC 9112 section 3.2.4 paragraph 5: the empty path and no query is the server-wide request.
#[test]
fn conn_api_options_absolute_form_with_empty_path_is_the_server_wide_request() {
    for (line, path, query, port) in [
        ("OPTIONS http://h:81 HTTP/1.1", "*", None, Some(81)),
        ("OPTIONS http://H HTTP/1.1", "*", None, None),
        ("OPTIONS http://h/ HTTP/1.1", "/", None, None),
        ("OPTIONS http://h/x HTTP/1.1", "/x", None, None),
        ("OPTIONS http://h?q=1 HTTP/1.1", "/", Some("q=1"), None),
        ("GET http://h HTTP/1.1", "/", None, None),
        ("HEAD http://h HTTP/1.1", "/", None, None),
        ("GET http://h?q=1 HTTP/1.1", "/", Some("q=1"), None),
    ] {
        let mut c = plain();
        feed(&mut c, format!("{line}\r\nHost: other\r\n\r\n").as_bytes());
        let h = head(&mut c);
        assert_eq!(
            (h.path.as_str(), h.query.as_deref()),
            (path, query),
            "{line}"
        );
        assert_eq!(h.authority.and_then(|a| a.port), port, "{line}");
    }
}

/// asterisk-form is for `OPTIONS` alone, and is that one octet.
#[test]
fn conn_api_asterisk_form_is_400_for_every_other_method_and_spelling() {
    for wire in [
        "GET * HTTP/1.1",
        "HEAD * HTTP/1.1",
        "POST * HTTP/1.1",
        "options * HTTP/1.1",
        "OPTIONS ** HTTP/1.1",
        "OPTIONS */ HTTP/1.1",
        "OPTIONS *?q HTTP/1.1",
        "OPTIONS %2A HTTP/1.1",
    ] {
        let mut c = plain();
        feed(&mut c, format!("{wire}\r\nHost: h\r\n\r\n").as_bytes());
        assert_eq!(
            next(&mut c),
            Some(Ev::Failed(Failure::Head(ParseError::BadTarget))),
            "{wire}"
        );
    }
    // `parse_head` is as it was: it does not take `OPTIONS` at all.
    assert_eq!(
        parse_head(b"OPTIONS * HTTP/1.1\r\nHost: h\r\n\r\n", &Limits::default()),
        Err(ParseError::MethodNotAllowed)
    );
}

/// The two connections refuse the same bytes with the same bytes: there is one set of rules.
#[test]
fn conn_api_refusals_are_byte_for_byte_those_of_a_session() {
    let long_line = format!("GET /{} HTTP/1.1\r\n", "a".repeat(9000));
    let long_method = format!("{} / HTTP/1.1\r\n", "A".repeat(9000));
    let long_head = format!(
        "GET / HTTP/1.1\r\nHost: h\r\nA: {}\r\n\r\n",
        "a".repeat(17000)
    );
    let mut heads: Vec<String> = [
        "GET / HTTP/1.1\nHost: h\n\n",
        "GET / HTTP/1.1\r\nHost: h\n\r\n\r\n",
        "\r\n\r\nGET / HTTP/1.1\r\nHost: h\r\n\r\n",
        "GET  / HTTP/1.1\r\nHost: h\r\n\r\n",
        "GET / HTTP/2.0\r\nHost: h\r\n\r\n",
        "GET / http/1.1\r\nHost: h\r\n\r\n",
        "HEAD / HTTP/1.1\r\nHost: h\r\nHost: h\r\n\r\n",
        "GET / HTTP/1.1\r\nHost : h\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: h\r\n X: y\r\n\r\n",
        "GET https://h/ HTTP/1.1\r\nHost: h\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 1, 2\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
        "HEAD / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: gzip\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        "GET / HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: 20000000\r\n\r\n",
        "HEAD / HTTP/1.1\r\nHost: h\r\nExpect: magic\r\nContent-Length: 1\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    heads.extend([long_line, long_method, long_head]);
    for wire in &heads {
        let mut s = Session::new(MemoryFiles::new(), Config::default());
        s.set_body_policy(BodyPolicy::Drain(ChunkedLimits::default()));
        s.set_time(Some(784_111_777));
        let mut c = plain();
        c.set_time(Some(784_111_777));
        s.feed(wire.as_bytes());
        c.feed(wire.as_bytes());
        while next(&mut c).is_some() {}
        let mut of_session = vec![0; 4096];
        let n = s.poll_transmit(&mut of_session).unwrap();
        of_session.truncate(n);
        assert!(n > 0, "{wire:?}");
        assert_eq!(text(&mut c).into_bytes(), of_session, "{wire:.80?}");
        assert_eq!(c.should_close(), s.should_close(), "{wire:.80?}");
    }
}

#[test]
fn body_stream_hands_content_over_as_it_arrives() {
    let mut c = plain();
    feed(
        &mut c,
        b"POST /e HTTP/1.1\r\nHost: h\r\nContent-Length: 10\r\n\r\nabc",
    );
    assert_eq!(head(&mut c).content, RequestContent::Length(10));
    assert_eq!(next(&mut c), Some(Ev::Body(b"abc".to_vec())));
    assert_eq!(next(&mut c), None);
    feed(&mut c, b"defg");
    assert_eq!(next(&mut c), Some(Ev::Body(b"defg".to_vec())));
    feed(&mut c, b"hijGET /next");
    assert_eq!(next(&mut c), Some(Ev::Body(b"hij".to_vec())));
    assert_eq!(next(&mut c), Some(Ev::End(Vec::new())));
    assert_eq!(next(&mut c), None, "a second request before the answer");

    let mut c = plain();
    feed(
        &mut c,
        b"PUT /e HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab",
    );
    assert_eq!(head(&mut c).content, RequestContent::Chunked);
    assert_eq!(next(&mut c), Some(Ev::Body(b"ab".to_vec())));
    feed(&mut c, b"cd\r\n0\r\nDigest: x\r\n\r\n");
    assert_eq!(next(&mut c), Some(Ev::Body(b"cd".to_vec())));
    assert_eq!(
        next(&mut c),
        Some(Ev::End(vec![("Digest".to_owned(), "x".to_owned())]))
    );
}

/// A megabyte through a 128-octet window: `feed` takes no more than the window, no piece exceeds
/// it, and nothing is taken while the program takes nothing.
#[test]
fn body_stream_is_bounded_by_the_window_and_pushes_back() {
    const TOTAL: usize = 1 << 20;
    for chunked in [false, true] {
        let mut c = with(|cfg| cfg.limits.input_window = 128);
        let mut wire = Vec::new();
        if chunked {
            for piece in vec![b'x'; TOTAL].chunks(4000) {
                httpkit::encode_chunk(piece, &mut wire);
            }
            httpkit::encode_last_chunk(&mut wire);
            feed(
                &mut c,
                b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n",
            );
        } else {
            wire = vec![b'x'; TOTAL];
            let h = format!("POST / HTTP/1.1\r\nHost: h\r\nContent-Length: {TOTAL}\r\n\r\n");
            feed(&mut c, h.as_bytes());
        }
        head(&mut c);
        let mut rest = &wire[..];
        let mut got = 0;
        loop {
            let taken = c.feed(rest);
            assert!(taken <= 128, "{taken}");
            rest = &rest[taken..];
            assert_eq!(c.feed(rest), 0, "more was taken without the program");
            match next(&mut c) {
                Some(Ev::Body(b)) => {
                    assert!(b.len() <= 128);
                    got += b.len();
                    assert!(got <= TOTAL, "content handed out twice");
                }
                Some(Ev::End(_)) => break,
                None => assert!(taken > 0, "wedged"),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!((got, rest.len()), (TOTAL, 0));
    }
}

/// Before the program answers, and whatever a peer sends, what is held stays within the head's
/// bound.
#[test]
fn body_stream_pipelined_input_is_held_up_to_the_head_bound_only() {
    let mut c = with(|cfg| cfg.limits.head.max_head = 200);
    feed(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    head(&mut c);
    next(&mut c);
    let flood = vec![b'A'; 100_000];
    assert_eq!(c.feed(&flood), 201);
    assert_eq!(c.feed(&flood), 0);
    assert_eq!(next(&mut c), None);
    c.respond(Response::new(200)).unwrap();
    output(&mut c);
    assert!(matches!(next(&mut c), Some(Ev::Failed(Failure::Head(_)))));
    // A head that never ends.
    let mut c = with(|cfg| cfg.limits.head.max_head = 200);
    assert_eq!(c.feed(b"GET / HTTP/1.1\r\n"), 16);
    assert_eq!(c.feed(&flood), 185);
    assert_eq!(
        next(&mut c),
        Some(Ev::Failed(Failure::Head(ParseError::HeadTooLarge)))
    );
}

#[test]
fn body_stream_content_over_max_body_is_413_at_it_and_not_under() {
    let limit = |n| with(|cfg| cfg.limits.content.max_body = n);
    let length = |n: usize| {
        format!(
            "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: {n}\r\n\r\n{}",
            "x".repeat(n)
        )
        .into_bytes()
    };
    let chunked = |n: usize| {
        format!(
            "POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nxxx\r\n{n:x}\r\n{}\r\n0\r\n\r\n",
            "x".repeat(n)
        )
        .into_bytes()
    };
    let at = run(limit(8), &length(8), &mut || usize::MAX, 4096);
    assert_eq!((at.ended, at.requests[0].2.len()), (1, 8));
    let over = run(limit(8), &length(9), &mut || usize::MAX, 4096);
    assert_eq!(over.failures, [Failure::TooLarge]);
    assert!(over.requests.is_empty(), "the head of a refused request");
    assert!(
        over.output
            .starts_with(b"HTTP/1.1 413 Content Too Large\r\n")
    );
    let at = run(limit(8), &chunked(5), &mut || usize::MAX, 4096);
    assert_eq!((at.ended, at.requests[0].2.len()), (1, 8));
    let over = run(limit(8), &chunked(6), &mut || usize::MAX, 4096);
    assert_eq!(
        over.failures,
        [Failure::Chunked(ChunkedError::BodyTooLarge)]
    );
    assert_eq!((over.ended, over.requests[0].2.len()), (0, 3));
    assert!(over.output.starts_with(b"HTTP/1.1 413 "));
}

#[test]
fn conn_api_every_split_of_every_fixture_is_identical() {
    for input in fixtures() {
        let reference = whole(&input);
        assert!(
            !reference.output.is_empty(),
            "{}",
            String::from_utf8_lossy(&input)
        );
        for at in 1..input.len() {
            let mut first = Some(at);
            let got = run(
                plain(),
                &input,
                &mut || first.take().unwrap_or(usize::MAX),
                4096,
            );
            assert_eq!(got, reference, "split at {at}");
        }
        for outbuf in [1, 7, 4096] {
            let got = run(plain(), &input, &mut || 1, outbuf);
            assert_eq!(got, reference, "a byte at a time, {outbuf}");
        }
        // Through windows too small for the content.
        let narrow = with(|cfg| cfg.limits.input_window = 1);
        assert_eq!(run(narrow, &input, &mut || usize::MAX, 3), reference);
    }
}

#[test]
fn conn_api_a_request_behind_content_is_the_next_request() {
    for input in &fixtures()[..6] {
        let t = whole(input);
        assert_eq!(t.failures, []);
        assert_eq!(t.ended, 2, "{t:?}");
        assert_eq!(
            (t.requests[1].0.as_str(), t.requests[1].1.as_str()),
            ("GET", "/after")
        );
        assert_eq!(t.requests[1].2, b"");
    }
    let chunked = whole(&fixtures()[3]);
    assert_eq!(chunked.requests[0].2, b"hello!");
}

#[test]
fn conn_api_mutated_input_never_panics_and_never_depends_on_the_cut() {
    let base = fixtures();
    let mut rng = SplitMix64(0x0c01_1a91);
    for _ in 0..iterations(3000) {
        let mut input = base[rng.below(base.len() as u64) as usize].clone();
        for _ in 0..=rng.below(4) {
            if input.is_empty() {
                break;
            }
            let at = rng.below(input.len() as u64) as usize;
            match rng.below(4) {
                0 => input[at] = rng.next() as u8,
                1 => input.insert(at, b"\r\n:; 0f\0"[rng.below(8) as usize]),
                2 => {
                    input.remove(at);
                }
                _ => input.truncate(at + 1),
            }
        }
        let reference = whole(&input);
        let window = 1 + rng.below(9) as usize;
        let narrow = with(|cfg| cfg.limits.input_window = window);
        let mut sizes = SplitMix64(rng.next());
        let got = run(
            narrow,
            &input,
            &mut || 1 + sizes.below(12) as usize,
            1 + rng.below(64) as usize,
        );
        assert_eq!(got, reference, "{}", String::from_utf8_lossy(&input));
    }
}

#[test]
fn body_incomplete_a_close_in_the_content_fails_and_never_ends() {
    for wire in [
        "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nhell",
        "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\n",
        "POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n",
    ] {
        let mut c = plain();
        feed(&mut c, wire.as_bytes());
        c.peer_closed();
        head(&mut c);
        let failure = loop {
            match next(&mut c) {
                Some(Ev::Body(_)) => {}
                Some(Ev::Failed(f)) => break f,
                other => panic!("{wire:?}: {other:?}"),
            }
        };
        assert_eq!(failure, Failure::Incomplete, "{wire:?}");
        assert_eq!(c.close_reason(), Some(CloseReason::IncompleteRequest));
        assert_eq!(c.respond(Response::new(200)), Err(SendError::NoRequest));
        assert!(text(&mut c).starts_with("HTTP/1.1 400 "), "{wire:?}");
        assert_eq!(next(&mut c), None);
        assert_eq!(c.close_stage(), CloseStage::Close);
    }
}

#[test]
fn body_incomplete_whole_content_still_buffered_at_the_close_is_delivered() {
    let mut c = plain();
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nhello",
    );
    c.peer_closed();
    head(&mut c);
    assert_eq!(next(&mut c), Some(Ev::Body(b"hello".to_vec())));
    assert_eq!(next(&mut c), Some(Ev::End(Vec::new())));
    c.respond(Response::new(204)).unwrap();
    assert_eq!(text(&mut c), "HTTP/1.1 204 No Content\r\n\r\n");
    assert_eq!(c.close_stage(), CloseStage::Close);
}

#[test]
fn body_incomplete_a_close_between_requests_is_no_failure() {
    let mut c = plain();
    c.peer_closed();
    assert_eq!(next(&mut c), None);
    assert_eq!(c.close_stage(), CloseStage::Close);
    assert_eq!(output(&mut c), b"");
}

fn only(change: impl FnOnce(&mut Timeouts)) -> Connection {
    with(|cfg| {
        let t = &mut cfg.timeouts;
        t.idle = None;
        t.head = None;
        t.body = None;
        t.write_stall = None;
        t.drain = None;
        t.min_head_rate = 0;
        t.min_body_rate = 0;
        change(t);
    })
}

/// Content that trickles in does not restart the limit on all of it, though the program takes
/// each octet as it comes.
#[test]
fn body_incomplete_a_deadline_in_the_content_is_408_and_a_failure() {
    let mut c = only(|t| t.body = Some(secs(10)));
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 100\r\n\r\n",
    );
    c.on_time(secs(0));
    head(&mut c);
    for second in 0..10 {
        c.on_time(secs(second));
        assert_eq!(next(&mut c), None, "{second}");
        feed(&mut c, b"x");
        assert_eq!(next(&mut c), Some(Ev::Body(b"x".to_vec())));
        c.on_time(secs(second));
    }
    let due = c.next_deadline().unwrap();
    assert_eq!((due.kind, due.at), (DeadlineKind::Body, secs(10)));
    c.on_time(secs(10));
    let failure = Failure::TimedOut(CloseReason::BodyTimeout);
    assert_eq!(next(&mut c), Some(Ev::Failed(failure)));
    assert_eq!(failure.status(), Some(408));
    assert!(text(&mut c).starts_with("HTTP/1.1 408 Request Timeout\r\n"));
    assert_eq!(next(&mut c), None);
}

#[test]
fn body_incomplete_content_that_is_all_here_has_no_deadline() {
    let mut c = only(|t| t.body = Some(secs(10)));
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\n\r\nok",
    );
    head(&mut c);
    c.on_time(secs(0));
    assert_eq!(c.next_deadline(), None);
    c.on_time(secs(99));
    assert_eq!(next(&mut c), Some(Ev::Body(b"ok".to_vec())));
}

#[test]
fn conn_api_idle_head_and_write_stall_deadlines_act() {
    let mut c = only(|t| t.idle = Some(secs(5)));
    c.on_time(secs(1));
    assert_eq!(c.next_deadline().unwrap().at, secs(6));
    c.on_time(secs(6));
    assert_eq!(c.close_reason(), Some(CloseReason::IdleTimeout));
    assert!(c.should_close() && output(&mut c).is_empty());

    let mut c = only(|t| t.head = Some(secs(5)));
    feed(&mut c, b"HEAD / HT");
    c.on_time(secs(0));
    c.on_time(secs(5));
    assert_eq!(
        next(&mut c),
        Some(Ev::Failed(Failure::TimedOut(CloseReason::HeadTimeout)))
    );
    let out = text(&mut c);
    assert!(
        out.starts_with("HTTP/1.1 408 ") && out.ends_with("\r\n\r\n"),
        "{out}"
    );

    let mut c = only(|t| t.write_stall = Some(secs(5)));
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n",
    );
    head(&mut c);
    assert_eq!(next(&mut c), None);
    c.on_time(secs(0));
    c.on_time(secs(5));
    let failure = Failure::TimedOut(CloseReason::WriteStalled);
    assert_eq!(next(&mut c), Some(Ev::Failed(failure)));
    assert_eq!(failure.status(), None);
    assert_eq!(c.close_stage(), CloseStage::Close);
    assert_eq!(output(&mut c), b"");
}

#[test]
fn conn_api_the_close_is_staged_and_the_drain_bounded() {
    let mut c = with(|cfg| cfg.timeouts.drain_bytes = 8);
    feed(
        &mut c,
        b"GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    );
    head(&mut c);
    c.respond(Response::new(200)).unwrap();
    assert_eq!(c.close_stage(), CloseStage::Flush);
    assert_eq!(
        next(&mut c),
        Some(Ev::End(Vec::new())),
        "a request without content still ends"
    );
    assert_eq!(next(&mut c), None);
    assert!(text(&mut c).contains("Connection: close\r\n"));
    assert_eq!(c.close_stage(), CloseStage::HalfClose);
    feed(&mut c, &[b'x'; 8]);
    assert_eq!(c.close_stage(), CloseStage::HalfClose);
    feed(&mut c, b"x");
    assert_eq!(c.close_stage(), CloseStage::Close);
}

#[test]
fn conn_tls_seam_the_transport_and_the_peer_are_reported() {
    let mut c = Connection::with_peer(ConnConfig::default(), Transport::Secure, "CN=device-7");
    assert_eq!(
        (c.transport(), *c.peer()),
        (Transport::Secure, "CN=device-7")
    );
    for _ in 0..2 {
        feed(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
        assert_eq!(head(&mut c).transport, Transport::Secure);
        next(&mut c);
        c.respond(Response::new(200)).unwrap();
        output(&mut c);
    }
    let mut c = plain();
    assert_eq!(c.transport(), Transport::Plain);
    feed(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(head(&mut c).transport, Transport::Plain);
}

/// A first octet of 22 is a `ClientHello` on a plaintext port; behind TLS it is only a bad
/// request.
#[test]
fn conn_tls_seam_a_client_hello_is_refused_on_plain_only() {
    let hello = b"\x16\x03\x01\x00\x05hello\r\n\r\n";
    let mut c = plain();
    feed(&mut c, hello);
    assert_eq!(next(&mut c), None);
    assert_eq!(c.close_reason(), Some(CloseReason::TlsOnPlainPort));
    assert_eq!(output(&mut c), b"");
    assert_eq!(c.close_stage(), CloseStage::Close);

    let mut c = Connection::new(ConnConfig::default(), Transport::Secure);
    feed(&mut c, hello);
    assert!(matches!(next(&mut c), Some(Ev::Failed(Failure::Head(_)))));
    assert!(text(&mut c).starts_with("HTTP/1.1 400 "));
}

#[test]
fn conn_tls_seam_an_absolute_target_must_name_the_scheme_of_the_transport() {
    for (transport, scheme, ok) in [
        (Transport::Plain, "http", true),
        (Transport::Plain, "https", false),
        (Transport::Secure, "https", true),
        (Transport::Secure, "HTTPS", true),
        (Transport::Secure, "http", false),
    ] {
        let mut c = Connection::new(ConnConfig::default(), transport);
        let wire = format!("GET {scheme}://target/p HTTP/1.1\r\nHost: other\r\n\r\n");
        feed(&mut c, wire.as_bytes());
        match next(&mut c) {
            Some(Ev::Head(h)) => {
                assert!(ok, "{wire}");
                assert_eq!(h.path, "/p");
                assert_eq!(
                    h.authority.unwrap().host,
                    httpkit::Host::Name("target".to_owned())
                );
            }
            Some(Ev::Failed(f)) => {
                assert!(!ok, "{wire}");
                assert_eq!(f, Failure::Head(ParseError::BadTarget));
            }
            other => panic!("{other:?}"),
        }
    }
}

const EXPECTING: &[u8] =
    b"POST / HTTP/1.1\r\nHost: h\r\nExpect: 100-Continue\r\nContent-Length: 2\r\n\r\n";

#[test]
fn conn_expect_100_is_sent_when_the_content_is_asked_for() {
    let mut c = plain();
    c.set_time(Some(0));
    feed(&mut c, EXPECTING);
    assert!(head(&mut c).expects_continue);
    assert!(!c.has_output(), "before the program has decided");
    assert_eq!(next(&mut c), None);
    assert_eq!(text(&mut c), "HTTP/1.1 100 Continue\r\n\r\n");
    assert_eq!(next(&mut c), None);
    assert!(!c.has_output(), "once");
    feed(&mut c, b"ok");
    assert_eq!(next(&mut c), Some(Ev::Body(b"ok".to_vec())));
    next(&mut c);
    c.respond(Response::new(200)).unwrap();
    assert!(text(&mut c).starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(!c.should_close());
}

#[test]
fn conn_expect_a_final_answer_on_the_head_sends_no_100_and_closes() {
    let mut c = plain();
    feed(&mut c, EXPECTING);
    head(&mut c);
    c.respond(Response::new(401)).unwrap();
    assert_eq!(next(&mut c), None);
    assert_eq!(
        text(&mut c),
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    assert!(c.should_close());
}

#[test]
fn conn_expect_http_1_0_and_no_content_get_no_100() {
    for wire in [
        "POST / HTTP/1.0\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nok",
        "POST / HTTP/1.0\r\nExpect: magic\r\nContent-Length: 2\r\n\r\nok",
        "POST / HTTP/1.1\r\nHost: h\r\nExpect: 100-continue\r\n\r\n",
    ] {
        let mut c = plain();
        feed(&mut c, wire.as_bytes());
        assert!(!head(&mut c).expects_continue, "{wire}");
        while next(&mut c).is_some() {}
        assert!(!c.has_output(), "{wire}");
    }
}

#[test]
fn conn_expect_anything_else_is_417_and_closes_only_over_unread_content() {
    let mut c = plain();
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nExpect: magic\r\n\r\n",
    );
    assert_eq!(next(&mut c), Some(Ev::Failed(Failure::Expectation)));
    let r = parse_responses(&output(&mut c), &[]);
    assert_eq!((r[0].status, r[0].header("Connection")), (417, None));
    assert!(!c.should_close());
    feed(&mut c, b"GET /2 HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(head(&mut c).path, "/2");

    let mut c = plain();
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nExpect: 100-continue, magic\r\nContent-Length: 2\r\n\r\nok",
    );
    assert_eq!(next(&mut c), Some(Ev::Failed(Failure::Expectation)));
    let r = parse_responses(&output(&mut c), &[]);
    assert_eq!(
        (r[0].status, r[0].header("Connection")),
        (417, Some("close"))
    );
    assert!(c.should_close());
}

/// A connection with one request of `method` and `version`, read to its end.
fn asked(method: &str, version: &str) -> Connection {
    let mut c = plain();
    let wire = format!("{method} / HTTP/{version}\r\nHost: h\r\nConnection: keep-alive\r\n\r\n");
    feed(&mut c, wire.as_bytes());
    head(&mut c);
    assert_eq!(next(&mut c), Some(Ev::End(Vec::new())));
    c
}

#[test]
fn conn_api_respond_frames_by_method_status_and_version() {
    for (method, version, status, expected) in [
        (
            "GET",
            "1.1",
            200,
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc",
        ),
        (
            "HEAD",
            "1.1",
            200,
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n",
        ),
        ("GET", "1.1", 204, "HTTP/1.1 204 No Content\r\n\r\n"),
        (
            "GET",
            "1.1",
            205,
            "HTTP/1.1 205 Reset Content\r\nContent-Length: 0\r\n\r\n",
        ),
        ("GET", "1.1", 304, "HTTP/1.1 304 Not Modified\r\n\r\n"),
        (
            "GET",
            "1.1",
            299,
            "HTTP/1.1 299 \r\nContent-Length: 3\r\n\r\nabc",
        ),
        (
            "GET",
            "1.0",
            200,
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: keep-alive\r\n\r\nabc",
        ),
    ] {
        let mut c = asked(method, version);
        c.respond(Response::new(status).body(b"abc".to_vec()))
            .unwrap();
        assert_eq!(text(&mut c), expected, "{method} {version} {status}");
        assert!(!c.should_close(), "{method} {version} {status}");
    }
    let mut c = asked("GET", "1.1");
    c.set_time(Some(0));
    c.respond(Response::new(200).close()).unwrap();
    assert_eq!(
        text(&mut c),
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\nDate: Thu, 01 Jan 1970 00:00:00 GMT\r\n\r\n"
    );
}

#[test]
fn conn_api_a_response_that_would_corrupt_the_stream_is_refused_and_can_be_redone() {
    let mut c = asked("GET", "1.1");
    for status in [0, 100, 101, 199, 600] {
        assert_eq!(
            c.respond(Response::new(status)),
            Err(SendError::Status(status))
        );
    }
    for name in ["Content-Length", "transfer-encoding", "CONNECTION", "Date"] {
        assert_eq!(
            c.respond(Response::new(200).header(name, "1")),
            Err(SendError::ReservedField(name.to_owned()))
        );
    }
    for (name, value) in [("X", "a\r\nSet-Cookie: b"), ("X y", "a"), ("", "a")] {
        assert!(matches!(
            c.respond(Response::new(200).header(name, value)),
            Err(SendError::Field(_))
        ));
    }
    assert_eq!(
        c.start_response(Response::new(200).body(vec![1]), None),
        Err(SendError::ContentGiven)
    );
    assert_eq!(c.write_body(b"x"), Err(SendError::NotStarted));
    assert_eq!(c.finish(), Err(SendError::NotStarted));
    assert!(!c.has_output());
    c.respond(Response::new(200)).unwrap();
    assert_eq!(c.respond(Response::new(200)), Err(SendError::NoRequest));
    assert_eq!(
        plain().respond(Response::new(200)),
        Err(SendError::NoRequest)
    );
}

#[test]
fn conn_api_streamed_responses_are_chunked_counted_or_closed() {
    let mut c = asked("GET", "1.1");
    c.start_response(Response::new(200), None).unwrap();
    assert_eq!(c.respond(Response::new(200)), Err(SendError::NoRequest));
    assert_eq!(c.write_body(b"hello"), Ok(5));
    assert_eq!(c.write_body(b""), Ok(0));
    assert!(!text(&mut c).contains("0\r\n\r\n"));
    assert_eq!(c.write_body(b"!"), Ok(1));
    assert!(!c.should_close());
    c.finish().unwrap();
    assert_eq!(text(&mut c), "1\r\n!\r\n0\r\n\r\n");
    assert!(!c.should_close());

    let mut c = asked("GET", "1.1");
    c.start_response(Response::new(200), Some(4)).unwrap();
    assert_eq!(c.write_body(b"ab"), Ok(2));
    assert_eq!(c.write_body(b"cde"), Err(SendError::TooMuchContent));
    assert_eq!(c.write_body(b"cd"), Ok(2));
    c.finish().unwrap();
    assert_eq!(
        text(&mut c),
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd"
    );
    assert!(!c.should_close());

    let mut c = asked("GET", "1.1");
    c.start_response(Response::new(200), Some(4)).unwrap();
    assert_eq!(c.write_body(b"ab"), Ok(2));
    output(&mut c);
    assert_eq!(c.finish(), Err(SendError::TooLittleContent));
    assert!(c.should_close(), "a short response must not be reused");

    let mut c = asked("GET", "1.0");
    c.start_response(Response::new(200), None).unwrap();
    assert_eq!(c.write_body(b"raw"), Ok(3));
    assert_eq!(
        text(&mut c),
        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nraw"
    );
    assert!(!c.should_close(), "more may follow");
    c.finish().unwrap();
    assert!(c.should_close());

    let mut c = asked("HEAD", "1.1");
    c.start_response(Response::new(200), None).unwrap();
    assert_eq!(c.write_body(b"dropped"), Ok(7));
    c.finish().unwrap();
    assert_eq!(text(&mut c), "HTTP/1.1 200 OK\r\n\r\n");
}

#[test]
fn conn_api_write_body_is_bounded_by_the_output_window() {
    let mut c = with(|cfg| cfg.limits.output_window = 100);
    feed(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    head(&mut c);
    next(&mut c);
    c.start_response(Response::new(200), Some(1000)).unwrap();
    output(&mut c);
    let data = [b'z'; 1000];
    assert_eq!(c.write_body(&data), Ok(100));
    assert_eq!(c.write_body(&data[100..]), Ok(0));
    let mut buf = [0u8; 30];
    assert_eq!(c.poll_transmit(&mut buf), 30);
    assert_eq!(c.write_body(&data[100..]), Ok(30));
    assert_eq!(output(&mut c).len(), 100);
}

/// Answering before the content has been read ends the reading: what follows is never a request.
#[test]
fn conn_api_an_answer_before_the_end_closes_and_reads_no_more() {
    for wire in [
        "POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 30\r\n\r\nGET /smuggled HTTP/1.1\r\n",
        "POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\nGET / HTTP/1.1\r\nHost: h\r\n\r\n",
    ] {
        let mut c = plain();
        feed(&mut c, wire.as_bytes());
        head(&mut c);
        c.respond(Response::new(403)).unwrap();
        assert_eq!(next(&mut c), None, "{wire}");
        assert!(text(&mut c).contains("Connection: close\r\n"));
        assert!(c.should_close());
        assert_eq!(c.feed(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n"), 27);
        assert_eq!(next(&mut c), None);
        assert!(!c.has_output());
    }
}

#[test]
fn conn_api_the_next_request_waits_for_the_response_to_be_taken() {
    let mut c = plain();
    let one = "GET /1 HTTP/1.1\r\nHost: h\r\n\r\n";
    feed(&mut c, format!("{one}{one}").as_bytes());
    head(&mut c);
    next(&mut c);
    c.respond(Response::new(200)).unwrap();
    assert_eq!(next(&mut c), None);
    let mut buf = [0u8; 5];
    c.poll_transmit(&mut buf);
    assert_eq!(next(&mut c), None);
    output(&mut c);
    assert_eq!(head(&mut c).path, "/1");
}

#[test]
fn conn_api_a_request_without_content_may_be_answered_before_its_end() {
    let mut c = plain();
    let one = |n| format!("GET /{n} HTTP/1.1\r\nHost: h\r\n\r\n");
    feed(&mut c, format!("{}{}", one(1), one(2)).as_bytes());
    head(&mut c);
    c.respond(Response::new(200)).unwrap();
    assert!(text(&mut c).starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(!c.should_close(), "nothing was left unread");
    assert_eq!(next(&mut c), Some(Ev::End(Vec::new())));
    assert_eq!(head(&mut c).path, "/2");
}

/// An early answer that takes its time is not interrupted by the limits on the content nobody
/// will read.
#[test]
fn conn_api_an_early_answer_is_under_no_content_deadline() {
    let mut c = only(|t| t.body = Some(secs(10)));
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 30\r\n\r\nab",
    );
    head(&mut c);
    c.on_time(secs(0));
    c.start_response(Response::new(403), None).unwrap();
    output(&mut c);
    c.on_time(secs(1));
    assert_eq!(c.next_deadline(), None);
    c.on_time(secs(100));
    assert_eq!(next(&mut c), None);
    assert_eq!(c.write_body(b"why"), Ok(3));
    c.finish().unwrap();
    assert_eq!(text(&mut c), "3\r\nwhy\r\n0\r\n\r\n");
    assert!(c.should_close());
}

#[test]
fn body_incomplete_a_chunk_fault_before_the_close_is_reported_as_the_fault() {
    let mut c = plain();
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nokXX",
    );
    c.peer_closed();
    head(&mut c);
    assert_eq!(next(&mut c), Some(Ev::Body(b"ok".to_vec())));
    assert_eq!(
        next(&mut c),
        Some(Ev::Failed(Failure::Chunked(ChunkedError::DataTerminator)))
    );
}

#[test]
fn body_incomplete_content_below_the_minimum_rate_is_cut_off() {
    let mut c = only(|t| {
        t.min_body_rate = 10;
        t.rate_grace = secs(2);
    });
    feed(
        &mut c,
        b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 100\r\n\r\n",
    );
    head(&mut c);
    c.on_time(secs(0));
    assert_eq!(c.next_deadline().unwrap().at, secs(2));
    feed(&mut c, &[b'x'; 30]);
    assert_eq!(next(&mut c), Some(Ev::Body(vec![b'x'; 30])));
    assert_eq!(c.next_deadline().unwrap().at, secs(5));
    c.on_time(secs(5));
    assert_eq!(
        next(&mut c),
        Some(Ev::Failed(Failure::TimedOut(CloseReason::BodyTimeout)))
    );
}
