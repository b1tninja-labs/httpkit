//! End to end: the real server on `127.0.0.1:0`, real sockets, real files.

mod common;

use std::io::Read;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use common::{PATIENCE, fixture_dir, pattern, start};

/// A time limit of the server's that must play no part in a test.
const NEVER: Duration = Duration::from_secs(600);

#[test]
fn get_serves_a_file() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let r = srv.client().get("/hello.txt");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"hello, world\n");
    assert_eq!(r.header("content-length").as_deref(), Some("13"));
    assert_eq!(r.header("accept-ranges").as_deref(), Some("bytes"));
}

#[test]
fn responses_carry_a_date_header_from_the_programs_clock() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    for path in ["/hello.txt", "/missing.txt"] {
        let r = srv.client().get(path);
        let date = r.header("date").expect("Date header");
        // IMF-fixdate: `Sun, 06 Nov 1994 08:49:37 GMT` is 29 octets and ends in GMT.
        assert_eq!(date.len(), 29, "{date}");
        assert!(date.ends_with(" GMT"), "{date}");
    }
}

#[test]
fn a_second_request_with_the_etag_is_304() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let first = srv.client().get("/hello.txt");
    let etag = first.header("etag").expect("ETag");
    assert!(etag.starts_with("W/\""), "{etag}");
    assert!(first.header("last-modified").is_some());
    let mut raw = TcpStream::connect(srv.addr).unwrap();
    let request = format!(
        "GET /hello.txt HTTP/1.1\r\nHost: h\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n"
    );
    std::io::Write::write_all(&mut raw, request.as_bytes()).unwrap();
    let mut answer = String::new();
    raw.read_to_string(&mut answer).unwrap();
    assert!(
        answer.starts_with("HTTP/1.1 304 Not Modified\r\n"),
        "{answer}"
    );
    assert!(answer.ends_with("\r\n\r\n"), "{answer}");
}

#[test]
fn get_serves_a_file_larger_than_every_buffer_intact() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let r = srv.client().get("/big.bin");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, pattern(100_000));
}

#[test]
fn zero_byte_file_is_200_with_empty_body_and_connection_stays_usable() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    let r = c.get("/empty.txt");
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), 0);
    assert_eq!(c.get("/hello.txt").status, 200);
}

#[test]
fn nested_file_is_served() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    assert_eq!(srv.client().get("/sub/a.txt").body, b"in sub\n");
}

#[test]
fn head_has_the_headers_and_no_body() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    c.send(b"HEAD /hello.txt HTTP/1.1\r\nHost: t\r\n\r\n");
    let r = c.response(true);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-length").as_deref(), Some("13"));
    // The connection is still in sync: a following GET gets its own answer.
    assert_eq!(c.get("/hello.txt").body, b"hello, world\n");
}

#[test]
fn range_gives_206_and_unsatisfiable_gives_416() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    c.send(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nRange: bytes=0-4\r\n\r\n");
    let r = c.response(false);
    assert_eq!(r.status, 206);
    assert_eq!(r.body, b"hello");
    assert_eq!(r.header("content-range").as_deref(), Some("bytes 0-4/13"));
    c.send(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nRange: bytes=100-\r\n\r\n");
    let r = c.response(false);
    assert_eq!(r.status, 416);
    assert_eq!(r.header("content-range").as_deref(), Some("bytes */13"));
    c.send(b"GET /big.bin HTTP/1.1\r\nHost: t\r\nRange: bytes=-5\r\n\r\n");
    let r = c.response(false);
    assert_eq!(r.status, 206);
    assert_eq!(r.body, &pattern(100_000)[99_995..]);
}

#[test]
fn missing_file_directory_and_root_are_404_and_keep_the_connection() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    assert_eq!(c.get("/nope.txt").status, 404);
    assert_eq!(c.get("/sub").status, 404, "a directory is never served");
    assert_eq!(c.get("/").status, 404, "no index file, no listing");
    assert_eq!(c.get("/hello.txt/x").status, 404);
    assert_eq!(c.get("/hello.txt").status, 200, "404 keeps the connection");
}

#[test]
fn keep_alive_serves_two_requests_on_one_connection() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    assert_eq!(c.get("/hello.txt").status, 200);
    assert_eq!(c.get("/sub/a.txt").body, b"in sub\n");
}

#[test]
fn pipelined_requests_are_answered_in_order() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    c.send(
        b"GET /hello.txt HTTP/1.1\r\nHost: t\r\n\r\n\
          GET /nope HTTP/1.1\r\nHost: t\r\n\r\n\
          GET /sub/a.txt HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(c.response(false).body, b"hello, world\n");
    assert_eq!(c.response(false).status, 404);
    let last = c.response(false);
    assert_eq!(last.body, b"in sub\n");
    assert_eq!(last.header("connection").as_deref(), Some("close"));
    c.expect_closed(PATIENCE);
}

#[test]
fn connection_close_closes_after_the_response() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    c.send(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
    let r = c.response(false);
    assert_eq!(r.status, 200);
    assert_eq!(r.header("connection").as_deref(), Some("close"));
    c.expect_closed(PATIENCE);
}

#[test]
fn hostile_requests_get_the_librarys_refusal_and_a_close() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let cases: [(&str, &[u8], u16); 4] = [
        (
            "bare LF",
            b"GET /hello.txt HTTP/1.1\nHost: t\n\n",
            400,
        ),
        (
            "TE and CL",
            b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n",
            400,
        ),
        (
            "encoded slash",
            b"GET /..%2fhello.txt HTTP/1.1\r\nHost: t\r\n\r\n",
            400,
        ),
        (
            "smuggled second request behind a body",
            b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nContent-Length: 30\r\n\r\nGET /hello.txt HTTP/1.1\r\n\r\n",
            400,
        ),
    ];
    for (name, bytes, status) in cases {
        let mut c = srv.client();
        // A well-formed request behind the hostile one must never be answered.
        let mut wire = bytes.to_vec();
        wire.extend_from_slice(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\n\r\n");
        c.send(&wire);
        let r = c.response(false);
        assert_eq!(r.status, status, "{name}");
        assert_eq!(r.header("connection").as_deref(), Some("close"), "{name}");
        c.expect_closed(PATIENCE);
    }
}

#[test]
fn partial_head_is_closed_after_the_head_timeout() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |o| {
        o.head_timeout = Duration::from_millis(300);
        o.idle_timeout = Duration::from_secs(60);
    });
    let mut c = srv.client();
    let sent = Instant::now();
    c.send(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\n");
    let r = c.response(false);
    assert_eq!(r.status, 408);
    assert_eq!(r.header("connection").as_deref(), Some("close"));
    let took = sent.elapsed();
    assert!(
        took >= Duration::from_millis(200),
        "closed too early: {took:?}"
    );
    c.expect_closed(PATIENCE);
    assert!(srv.finish().contains(" closed: head timeout"));
}

#[test]
fn a_trickling_head_does_not_extend_the_head_timeout() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |o| {
        o.head_timeout = Duration::from_secs(1);
        o.idle_timeout = NEVER;
    });
    let mut c = srv.client();
    // A byte every 50 ms or slower, and at least a minute's worth of them: the answer has to come
    // while the head is still trickling in.
    let head = format!(
        "GET /hello.txt HTTP/1.1\r\nHost: t\r\nX-A: {}",
        "a".repeat(1200)
    );
    let mut bytes = head.bytes();
    loop {
        let b = bytes
            .next()
            .expect("no answer while the head was trickling in");
        if !c.try_send(&[b]) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        // Looked at just before the next write: writing to a fully closed connection would reset
        // it and could destroy the answer (RFC 9112 section 9.6 paragraph 9).
        if c.has_input() {
            break;
        }
    }
    assert_eq!(c.response(false).status, 408);
}

#[test]
fn silent_connection_is_closed_after_the_idle_timeout_but_a_slow_head_is_not_idle() {
    let dir = fixture_dir();
    // Long enough for a slow client to get its request in after connecting.
    let idle = Duration::from_secs(3);
    let srv = start(dir.path(), |o| {
        o.idle_timeout = idle;
        o.head_timeout = NEVER;
    });
    let mut c = srv.client();
    // The server's wait starts once it has answered, so no earlier than this.
    let asked = Instant::now();
    assert_eq!(c.get("/hello.txt").status, 200);
    c.expect_closed(PATIENCE);
    let took = asked.elapsed();
    assert!(took >= idle, "closed too early: {took:?}");
    // A connection that never sends anything is idle too.
    let mut silent = srv.client();
    silent.expect_closed(PATIENCE);
}

#[test]
fn the_connection_cap_closes_the_extra_connection_at_once() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |o| {
        o.max_connections = 1;
        o.idle_timeout = NEVER;
        o.head_timeout = NEVER;
    });
    let mut first = srv.client();
    assert_eq!(first.get("/hello.txt").status, 200);
    let mut second = srv.client();
    // No time limit of the server's is as short as this, so only the cap can have closed it.
    second.expect_closed(PATIENCE);
    // The first connection is unaffected.
    assert_eq!(first.get("/hello.txt").status, 200);
    // Once it goes away the slot is free again.
    drop(first);
    let deadline = Instant::now() + PATIENCE;
    loop {
        let mut c = srv.client();
        // A refused connection may be gone before the request is written.
        c.try_send(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n");
        let mut buf = [0u8; 16];
        let got = c.reader_mut().read(&mut buf).unwrap_or(0);
        if got > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "slot never freed");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn the_log_has_peer_method_target_status_and_never_headers_or_payload() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    c.send(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nX-Secret: hunter2\r\nAuthorization: Bearer abc\r\n\r\n");
    assert_eq!(c.response(false).status, 200);
    assert_eq!(c.get("/nope%41").status, 404);
    // A refusal closes the connection, so each one gets its own.
    assert_eq!(srv.client().get("/a%2fb").status, 400);
    let path = format!("/{}", "a".repeat(5000));
    let mut long_client = srv.client();
    long_client.send(format!("GET {path} HTTP/1.1\r\nHost: t\r\n\r\n").as_bytes());
    assert_eq!(long_client.response(false).status, 400);
    let log = srv.finish();
    assert!(log.contains("127.0.0.1:"), "{log}");
    assert!(log.contains(" GET /hello.txt 200"), "{log}");
    assert!(log.contains(" GET /nope%2541 404"), "{log}");
    assert!(log.contains(" GET /a%252fb 400"), "{log}");
    assert!(
        !log.contains("hunter2") && !log.contains("Bearer") && !log.contains("Host"),
        "{log}"
    );
    assert!(
        log.lines().all(|l| l.len() < 250),
        "log lines are bounded: {log}"
    );
    assert!(log.contains("..."), "long target is truncated: {log}");
}

#[test]
fn quiet_logs_nothing() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |o| o.quiet = true);
    assert_eq!(srv.client().get("/hello.txt").status, 200);
    assert_eq!(srv.finish(), "");
}

#[test]
fn max_runtime_stops_the_server_and_closes_open_connections() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |o| {
        // The server stops by its own clock: this is the time the client has to get its answer.
        o.max_runtime = Some(Duration::from_secs(5));
        o.idle_timeout = NEVER;
        o.head_timeout = NEVER;
    });
    let mut c = srv.client();
    assert_eq!(c.get("/hello.txt").status, 200);
    c.expect_closed(PATIENCE);
    let addr = srv.addr;
    srv.finish();
    // The listener is gone.
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
}

#[test]
fn a_file_deleted_between_requests_is_404_not_a_stale_answer() {
    let dir = fixture_dir();
    let srv = start(dir.path(), |_| {});
    let mut c = srv.client();
    assert_eq!(c.get("/sub/a.txt").status, 200);
    std::fs::remove_file(dir.path().join("sub").join("a.txt")).unwrap();
    assert_eq!(c.get("/sub/a.txt").status, 404);
}
