//! Checks of the server side that a mutation run showed no other test to hold in place. Each test
//! names the change to the code that it fails under.
mod rows_common;

use core::time::Duration;
use std::io;

use httpkit::conn::{ConnConfig, Connection, Event, Failure, Response, SendError, Transport};
use httpkit::{
    BodyPolicy, CloseReason, CloseStage, Config, DeadlineKind, FileInfo, FileProvider, Limits,
    ParseError, SafePath, Session, Timeouts, parse_head, request::parse_authority,
};
use rows_common::{files, policies, run_with};

/// The statuses answered to `input` under one body policy (`false` refuses, `true` drains), and
/// whether the connection closed.
fn answer(input: &[u8], drain: bool) -> (Vec<u16>, bool) {
    let [refuse, drained] = policies();
    let policy = if drain { drained } else { refuse };
    let (out, closed) = run_with(files(), Config::default(), policy, input);
    let text = String::from_utf8_lossy(&out).into_owned();
    let statuses = text
        .match_indices("HTTP/1.1 ")
        .map(|(i, _)| text[i + 9..i + 12].parse().unwrap())
        .collect();
    (statuses, closed)
}

/// A request with `fields`, followed by a zero chunk and a second request that must not be read.
fn refused(fields: &str, status: u16) {
    let input = format!(
        "GET /a.txt HTTP/1.1\r\nHost: h\r\n{fields}\r\n0\r\n\r\nGET /a.txt HTTP/1.1\r\nHost: h\r\n\r\n"
    );
    for drain in [false, true] {
        assert_eq!(
            answer(input.as_bytes(), drain),
            (vec![status], true),
            "{fields:?} drain={drain}"
        );
    }
}

/// A request whose head is `head` and nothing wrong after it, refused with `status`.
fn refused_line(head: &str, status: u16) {
    let input = format!("{head}\r\n\r\nGET /a.txt HTTP/1.1\r\nHost: h\r\n\r\n");
    for drain in [false, true] {
        assert_eq!(
            answer(input.as_bytes(), drain),
            (vec![status], true),
            "{head:?} drain={drain}"
        );
    }
}

fn taken(c: &mut Connection) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let n = c.poll_transmit(&mut buf);
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// A comma, a quote or a backslash inside a quoted parameter is part of the parameter: the list is
/// split, and each member judged, as RFC 9110 section 10.1.4 reads it. A well-formed list with a
/// coding before `chunked` is `501` (not implemented), not the `400` of a malformed one.
#[test]
fn a_quoted_parameter_of_a_transfer_coding_is_one_member() {
    for value in [
        r#"gzip;a="x", chunked"#,
        r#"gzip;a="", chunked"#,
        r#"gzip;a="x,y", chunked"#,
        r#"gzip;a=",", chunked"#,
        r#"gzip;a="\",", chunked"#,
        r#"gzip;a="x\"y", chunked"#,
        r#"gzip;a="\\", chunked"#,
        r#"gzip;a=";chunked", chunked"#,
        r#"gzip;a="x" ; b="y", chunked"#,
    ] {
        refused(&format!("Transfer-Encoding: {value}\r\n"), 501);
    }
}

/// A quoted-string that is not closed, or is followed by something else, is `400`; so is a comma
/// that only a quoted-string would have hidden.
#[test]
fn a_faulty_quoted_parameter_of_a_transfer_coding_is_400() {
    for value in [
        r#"gzip;a="x, chunked"#,
        r#"gzip;a="x\", chunked"#,
        r#"gzip;a="x"y, chunked"#,
        r#"gzip;a="x""y", chunked"#,
        r#"gzip;a=x"y, chunked"#,
        r"gzip\, chunked",
        r#"chunked, gzip;a="x""#,
        r#"gzip;a="chunked"#,
    ] {
        refused(&format!("Transfer-Encoding: {value}\r\n"), 400);
    }
}

/// Fails if the digits of a port are not checked before `u16::from_str`, which takes a sign.
#[test]
fn a_port_with_a_sign_is_not_a_port() {
    for port in ["+80", "+0", "-1", "8 0"] {
        assert_eq!(
            parse_authority(&format!("h:{port}")),
            Err(ParseError::BadHost),
            "{port}"
        );
    }
    refused_line("GET /a.txt HTTP/1.1\r\nHost: h:+80", 400);
}

/// Fails if a version is taken for a later 1.x one by its first eight octets.
#[test]
fn a_version_longer_than_eight_octets_is_400() {
    for version in ["HTTP/1.2x", "HTTP/1.20", "HTTP/1.9.", "HTTP/1.x"] {
        refused_line(&format!("GET /a.txt {version}\r\nHost: h"), 400);
    }
}

/// Fails if `conn` keeps a connection open after a `417` to a request that asked for the close.
#[test]
fn conn_a_417_to_a_request_that_asked_for_the_close_closes() {
    let mut c = Connection::new(ConnConfig::default(), Transport::Plain);
    let request = b"GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\nExpect: x\r\n\r\n";
    assert_eq!(c.feed(request), request.len());
    assert!(matches!(
        c.poll_event(),
        Some(Event::Failed(Failure::Expectation))
    ));
    let text = String::from_utf8(taken(&mut c)).unwrap();
    assert!(text.starts_with("HTTP/1.1 417 "), "{text}");
    assert!(text.contains("\r\nConnection: close\r\n"), "{text}");
    assert!(c.should_close());
}

/// Fails if the octets of one request's content count towards the minimum rate of the next one's,
/// which would let a slow second request stay for as long as the first was large.
#[test]
fn conn_content_is_rated_afresh_for_each_request() {
    let mut cfg = ConnConfig::default();
    cfg.timeouts.body = None;
    cfg.timeouts.head = None;
    cfg.timeouts.idle = None;
    cfg.timeouts.min_body_rate = 10;
    cfg.timeouts.rate_grace = Duration::from_secs(2);
    let mut c = Connection::new(cfg, Transport::Plain);
    let head = b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 1000\r\n\r\n";
    for start in [100, 200] {
        assert_eq!(c.feed(head), head.len());
        assert!(matches!(c.poll_event(), Some(Event::Head(_))));
        c.on_time(Duration::from_secs(start));
        assert_eq!(
            c.next_deadline().map(|d| (d.kind, d.at)),
            Some((DeadlineKind::Body, Duration::from_secs(start + 2)))
        );
        assert_eq!(c.feed(&[b'x'; 1000]), 1000);
        while !matches!(c.poll_event(), Some(Event::End(_))) {}
        c.respond(Response::new(204)).unwrap();
        taken(&mut c);
    }
}

/// Fails if a connection dropped for a stalled write still takes content for the response.
#[test]
fn conn_no_content_is_taken_after_a_stalled_write_dropped_the_connection() {
    let mut cfg = ConnConfig::default();
    cfg.timeouts.write_stall = Some(Duration::from_secs(5));
    let mut c = Connection::new(cfg, Transport::Plain);
    let request = b"GET / HTTP/1.1\r\nHost: h\r\n\r\n";
    assert_eq!(c.feed(request), request.len());
    while !matches!(c.poll_event(), Some(Event::End(_))) {}
    c.start_response(Response::new(200), None).unwrap();
    c.on_time(Duration::ZERO);
    c.on_time(Duration::from_secs(5));
    assert_eq!(c.close_reason(), Some(CloseReason::WriteStalled));
    assert_eq!(c.write_body(b"x"), Err(SendError::NotStarted));
    assert_eq!(c.finish(), Err(SendError::NotStarted));
}

/// A file whose provider gives an entity tag that is not one.
struct Tagged(&'static str);

impl FileProvider for Tagged {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(0))
    }
    fn file_info(&self, _: &SafePath) -> io::Result<Option<FileInfo>> {
        Ok(Some(FileInfo::new(0).with_etag(self.0)))
    }
    fn read_at(&self, _: &SafePath, _: u64, _: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

/// Fails if a provider's entity tag is sent without being checked against the grammar: the
/// response is served without it.
#[test]
fn a_provider_tag_that_is_not_an_entity_tag_is_not_sent() {
    for tag in ["v1", "\"a\"b\"", "w/\"v1\"", "\"v1\"\r\nX: y"] {
        let request = b"GET /a HTTP/1.1\r\nHost: h\r\n\r\n";
        let (out, _) = run_with(Tagged(tag), Config::default(), BodyPolicy::Refuse, request);
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 200 "), "{tag:?}: {text}");
        assert!(!text.contains("ETag"), "{tag:?}: {text}");
    }
}

/// Fails if `:` or `@`, which RFC 3986 allows in a path segment and in a query, is refused there.
#[test]
fn a_colon_and_an_at_sign_are_part_of_a_target() {
    let head = b"GET /a:b@c?d:e@f:@ HTTP/1.1\r\nHost: h\r\n\r\n";
    let request = parse_head(head, &Limits::default()).unwrap();
    assert_eq!(request.path, "/a:b@c");
    assert_eq!(request.query.as_deref(), Some("d:e@f:@"));
}

/// A plain connection with every time limit off but what `change` turns on.
fn timed(change: impl FnOnce(&mut Timeouts)) -> Connection {
    let mut cfg = ConnConfig::default();
    let t = &mut cfg.timeouts;
    t.idle = None;
    t.head = None;
    t.body = None;
    t.write_stall = None;
    t.drain = None;
    t.min_head_rate = 0;
    t.min_body_rate = 0;
    change(t);
    Connection::new(cfg, Transport::Plain)
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn due(c: &Connection) -> Option<(DeadlineKind, Duration)> {
    c.next_deadline().map(|d| (d.kind, d.at))
}

/// Feeds one request and takes its `Head` and `End`.
fn asked(c: &mut Connection, request: &[u8]) {
    assert_eq!(c.feed(request), request.len());
    assert!(matches!(c.poll_event(), Some(Event::Head(_))));
    assert!(matches!(c.poll_event(), Some(Event::End(_))));
}

/// Fails if `conn` does not apply the drain limit, or still waits for something once it has.
#[test]
fn conn_the_drain_has_a_deadline_and_then_nothing_has() {
    let mut c = timed(|t| {
        t.idle = Some(secs(50));
        t.drain = Some(secs(3));
        t.drain_bytes = 4;
    });
    asked(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    c.respond(Response::new(204).close()).unwrap();
    taken(&mut c);
    assert_eq!(c.close_stage(), CloseStage::HalfClose);
    c.on_time(secs(10));
    assert_eq!(due(&c), Some((DeadlineKind::Drain, secs(13))));
    assert_eq!(c.feed(b"xxxxx"), 5);
    assert_eq!(c.close_stage(), CloseStage::Close);
    c.on_time(secs(11));
    assert_eq!(c.next_deadline(), None);
}

/// Fails if a head's time is counted from when the connection went idle, not from the head.
#[test]
fn conn_a_head_is_timed_from_its_own_start() {
    let mut c = timed(|t| {
        t.idle = Some(secs(30));
        t.head = Some(secs(10));
    });
    c.on_time(secs(0));
    assert_eq!(due(&c), Some((DeadlineKind::Idle, secs(30))));
    assert_eq!(c.feed(b"GET /"), 5);
    assert_eq!(c.next_deadline(), None);
    c.on_time(secs(25));
    assert_eq!(due(&c), Some((DeadlineKind::Head, secs(35))));
}

/// Fails if the octets of a head received so far do not count towards its minimum rate.
#[test]
fn conn_a_head_is_rated_by_the_octets_received() {
    let mut c = timed(|t| {
        t.min_head_rate = 1;
        t.rate_grace = secs(2);
    });
    assert_eq!(c.feed(b"GET /"), 5);
    c.on_time(secs(100));
    assert_eq!(due(&c), Some((DeadlineKind::Head, secs(107))));
}

/// Fails if taking nothing restarts the write-stall limit, or taking some output does not.
#[test]
fn conn_only_output_that_is_taken_restarts_the_write_stall_limit() {
    let mut c = timed(|t| t.write_stall = Some(secs(30)));
    asked(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    c.respond(Response::new(200).body(vec![b'x'; 100])).unwrap();
    c.on_time(secs(0));
    assert_eq!(due(&c), Some((DeadlineKind::WriteStall, secs(30))));
    assert_eq!(c.poll_transmit(&mut []), 0);
    c.on_time(secs(10));
    assert_eq!(due(&c), Some((DeadlineKind::WriteStall, secs(30))));
    assert_eq!(c.poll_transmit(&mut [0; 1]), 1);
    c.on_time(secs(20));
    assert_eq!(due(&c), Some((DeadlineKind::WriteStall, secs(50))));
}

/// Fails if `has_output` does not say whether there is something to take.
#[test]
fn conn_has_output_while_there_is_output_to_take() {
    let mut c = timed(|_| {});
    assert!(!c.has_output());
    asked(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    assert!(!c.has_output());
    c.respond(Response::new(204)).unwrap();
    assert!(c.has_output());
    taken(&mut c);
    assert!(!c.has_output());
}

/// Fails if an end of stream drops a request that has arrived and not yet been read.
#[test]
fn conn_a_request_received_before_the_end_of_stream_is_still_delivered() {
    let mut c = timed(|_| {});
    let request = b"GET / HTTP/1.1\r\nHost: h\r\n\r\n";
    assert_eq!(c.feed(request), request.len());
    c.peer_closed();
    assert!(!c.should_close());
    assert_eq!(c.close_stage(), CloseStage::Open);
    assert!(matches!(c.poll_event(), Some(Event::Head(_))));
}

/// Fails if input that arrives once the connection is to close is held instead of thrown away:
/// while the last response is still being taken, and after an idle time-out.
#[test]
fn conn_input_after_the_close_is_decided_is_thrown_away() {
    let flood = vec![b'x'; 100_000];

    let mut c = timed(|_| {});
    asked(&mut c, b"GET / HTTP/1.1\r\nHost: h\r\n\r\n");
    c.respond(Response::new(204).close()).unwrap();
    assert_eq!(c.close_stage(), CloseStage::Flush);
    assert_eq!(c.feed(&flood), flood.len());

    let mut c = timed(|t| t.idle = Some(secs(1)));
    c.on_time(secs(0));
    c.on_time(secs(1));
    assert_eq!(c.close_reason(), Some(CloseReason::IdleTimeout));
    assert_eq!(c.feed(&flood), flood.len());
}

/// Fails if a session whose connection is over still waits for something.
#[test]
fn a_session_that_is_closed_has_no_deadline() {
    let mut s = Session::new(files(), Config::default());
    let mut timeouts = Timeouts::default();
    timeouts.drain_bytes = 4;
    s.set_timeouts(timeouts);
    let request = b"GET /a.txt HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n";
    assert_eq!(s.feed(request), request.len());
    let mut buf = [0; 512];
    while s.has_output() {
        s.poll_transmit(&mut buf).unwrap();
    }
    assert_eq!(s.close_stage(), CloseStage::HalfClose);
    assert_eq!(s.feed(b"xxxxx"), 5);
    assert_eq!(s.close_stage(), CloseStage::Close);
    s.on_time(secs(1));
    assert_eq!(s.next_deadline(), None);
}

/// A file modified at `.0`, a time the provider says is a strong validator.
struct Modified(u64);

impl FileProvider for Modified {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(4))
    }
    fn file_info(&self, _: &SafePath) -> io::Result<Option<FileInfo>> {
        let mut info = FileInfo::new(4);
        info.last_modified = Some(self.0);
        info.last_modified_is_strong = true;
        Ok(Some(info))
    }
    fn read_at(&self, _: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let rest = b"abcd".get(usize::try_from(offset).unwrap()..).unwrap();
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

/// Fails if a modification time equal to the clock is treated as one in the future, which would
/// stop an `If-Range` date from matching it.
#[test]
fn a_modification_time_equal_to_the_clock_is_not_clamped() {
    let now = 784_111_777;
    let request = b"GET /a HTTP/1.1\r\nHost: h\r\nRange: bytes=0-1\r\n\
        If-Range: Sun, 06 Nov 1994 08:49:37 GMT\r\n\r\n";
    let mut s = Session::new(Modified(now), Config::default());
    s.set_time(Some(now));
    assert_eq!(s.feed(request), request.len());
    let mut out = Vec::new();
    let mut buf = [0; 512];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    assert!(out.starts_with(b"HTTP/1.1 206 "), "{out:?}");
}
