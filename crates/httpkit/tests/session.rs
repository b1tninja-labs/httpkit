//! Session driver tests: fragmentation, keep-alive, pipelining, HEAD, close semantics, faults.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;

use std::io;

use common::{A_EFI_LEN, BIG_LEN, drive, drive_whole, files, get, parse_responses, pattern};
use httpkit::{Config, FileInfo, FileProvider, Limits, SafePath, Session};

#[test]
fn simple_get_and_content_headers() {
    let (out, closed) = drive_whole(&get("/boot/a.efi"));
    let r = &parse_responses(&out, &[])[0];
    assert_eq!(r.status, 200);
    assert_eq!(r.header("Content-Length"), Some("1000"));
    assert_eq!(r.header("Content-Type"), Some("application/octet-stream"));
    assert_eq!(r.header("Accept-Ranges"), Some("bytes"));
    assert!(r.header("Transfer-Encoding").is_none());
    assert!(r.header("Date").is_none(), "no clock in a sans-I/O core");
    assert_eq!(r.body, pattern(A_EFI_LEN));
    assert!(!closed, "HTTP/1.1 stays open");
}

#[test]
fn not_found_keeps_connection_and_percent_decoding_is_applied() {
    let mut input = get("/nope.efi");
    input.extend(get("/sp%20ace.efi"));
    let (out, closed) = drive_whole(&input);
    let rs = parse_responses(&out, &[]);
    assert_eq!(rs.iter().map(|r| r.status).collect::<Vec<_>>(), [404, 200]);
    assert_eq!(rs[1].body.len(), 10);
    assert!(!closed);
}

#[test]
fn head_has_length_but_no_body() {
    let (out, _) = drive_whole(b"HEAD /big.wim HTTP/1.1\r\nHost: h\r\n\r\n");
    assert!(out.ends_with(b"\r\n\r\n"));
    let r = &parse_responses(&out, &[true])[0];
    assert_eq!(
        (r.status, r.header("Content-Length")),
        (200, Some("100000"))
    );
    let (out, _) = drive_whole(b"HEAD /missing HTTP/1.1\r\nHost: h\r\n\r\n");
    assert!(out.ends_with(b"\r\n\r\n"));
    assert_eq!(parse_responses(&out, &[true])[0].status, 404);
}

#[test]
fn keep_alive_and_close_semantics() {
    // Connection: close on 1.1 -> close after the response, header echoed.
    let (out, closed) =
        drive_whole(b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n");
    assert!(closed);
    assert_eq!(
        parse_responses(&out, &[])[0].header("Connection"),
        Some("close")
    );
    // HTTP/1.0 default closes; with keep-alive it stays and says so.
    let (_, closed) = drive_whole(b"GET /boot/a.efi HTTP/1.0\r\n\r\n");
    assert!(closed);
    let (out, closed) = drive_whole(b"GET /boot/a.efi HTTP/1.0\r\nConnection: keep-alive\r\n\r\n");
    assert!(!closed);
    assert_eq!(
        parse_responses(&out, &[])[0].header("Connection"),
        Some("keep-alive")
    );
    // Requests after a closing one are never answered.
    let mut input = b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n".to_vec();
    input.extend(get("/boot/a.efi"));
    let (out, _) = drive_whole(&input);
    assert_eq!(parse_responses(&out, &[]).len(), 1);
}

#[test]
fn pipelined_requests_are_answered_in_order() {
    let mut input = Vec::new();
    input.extend(get("/boot/a.efi"));
    input.extend(b"HEAD /big.wim HTTP/1.1\r\nHost: h\r\n\r\n");
    input.extend(get("/nope"));
    input.extend(b"GET /big.wim HTTP/1.1\r\nHost: h\r\nRange: bytes=-10\r\n\r\n");
    let (out, closed) = drive_whole(&input);
    let rs = parse_responses(&out, &[false, true, false, false]);
    assert_eq!(
        rs.iter().map(|r| r.status).collect::<Vec<_>>(),
        [200, 200, 404, 206]
    );
    assert_eq!(rs[3].body, pattern(BIG_LEN)[BIG_LEN - 10..]);
    assert!(!closed);
}

#[test]
fn any_fragmentation_and_output_buffer_gives_identical_bytes() {
    let mut input = Vec::new();
    input.extend(get("/boot/a.efi"));
    input.extend(b"GET /big.wim HTTP/1.1\r\nHost: h\r\nRange: bytes=1000-70000\r\n\r\n");
    input.extend(b"HEAD /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n");
    input.extend(b"GET /x HTTP/1.1\r\nHost: h\r\nBad Header: x\r\n\r\n");
    input.extend(get("/never"));
    let (want, want_closed) = drive_whole(&input);
    assert!(want_closed);
    for frag in [1usize, 2, 3, 7, 64, 1000] {
        for outbuf in [1usize, 5, 4096] {
            let mut n = 0usize;
            let (got, closed) = drive(
                &input,
                &mut || {
                    n += 1;
                    frag + n % 2 // vary
                },
                outbuf,
                Config::default(),
            );
            assert_eq!(got, want, "frag={frag} outbuf={outbuf}");
            assert!(closed);
        }
    }
}

#[test]
fn byte_at_a_time_split_inside_crlf_and_blank_line() {
    let input = b"\r\nGET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n".to_vec();
    let (out, _) = drive(&input, &mut || 1, 3, Config::default());
    assert_eq!(parse_responses(&out, &[])[0].status, 200);
    // A second blank line is refused no matter how the bytes arrive.
    let input = b"\r\n\r\nGET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n".to_vec();
    for f in [1usize, 2, 3, 100] {
        let (out, closed) = drive(&input, &mut || f, 64, Config::default());
        let rs = parse_responses(&out, &[]);
        assert_eq!((rs.len(), rs[0].status, closed), (1, 400, true), "frag {f}");
    }
}

#[test]
fn oversize_heads_get_414_and_431_and_unterminated_input_is_bounded() {
    let (out, closed) = drive_whole(format!("GET /{} HTTP/1.1\r\n", "a".repeat(9000)).as_bytes());
    assert_eq!(parse_responses(&out, &[])[0].status, 414);
    assert!(closed);
    let mut big = String::from("GET / HTTP/1.1\r\nHost: h\r\n");
    for i in 0..100 {
        big.extend(std::iter::once(format!("X-{i}: v\r\n")));
    }
    big.push_str("\r\n");
    let (out, _) = drive_whole(big.as_bytes());
    assert_eq!(parse_responses(&out, &[])[0].status, 431);
    // A never-ending header without CRLFCRLF is cut off by the size limit, not buffered forever.
    let mut s = Session::new(files(), Config::default());
    let junk = vec![b'a'; 1024];
    let mut fed = 0usize;
    for _ in 0..1000 {
        fed += s.feed(&junk);
        if s.should_close() || s.has_output() {
            break;
        }
    }
    assert!(fed <= 16 * 1024 + 1024, "fed {fed}");
    let mut buf = [0u8; 4096];
    let n = s.poll_transmit(&mut buf).unwrap();
    assert!(buf[..n].starts_with(b"HTTP/1.1 501") || buf[..n].starts_with(b"HTTP/1.1 431"));
    let cfg = Config {
        limits: Limits {
            max_head: 100,
            ..Limits::default()
        },
        ..Config::default()
    };
    let mut s = Session::new(files(), cfg);
    let _ = s.feed(&[b'X'; 99]);
    s.feed(b"\r\nX-Y: 1\r\n");
    s.feed(b"\r\n");
    assert!(s.has_output());
}

#[test]
fn method_and_version_errors_have_allow_and_close() {
    let (out, closed) = drive_whole(b"POST /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n");
    let r = &parse_responses(&out, &[])[0];
    assert_eq!(
        (r.status, r.header("Allow")),
        (405, Some("GET, HEAD, OPTIONS"))
    );
    assert!(closed);
    let (out, _) = drive_whole(b"GET / HTTP/2.0\r\nHost: h\r\n\r\n");
    assert_eq!(parse_responses(&out, &[])[0].status, 505);
    let (out, _) = drive_whole(b"BREW / HTTP/1.1\r\nHost: h\r\n\r\n");
    assert_eq!(parse_responses(&out, &[])[0].status, 501);
}

#[test]
fn hostile_paths_get_400_and_close() {
    for p in [
        "/..%2f..%2fetc/passwd",
        "/a/%2e%2e/b",
        "/C:/boot.ini",
        "/%252e%252e/x",
        "/CON",
        "/a%00",
    ] {
        let (out, closed) = drive_whole(&get(p));
        assert_eq!(parse_responses(&out, &[])[0].status, 400, "{p}");
        assert!(closed, "{p}");
    }
}

#[test]
fn content_type_hook() {
    fn by_extension(p: &SafePath) -> &'static str {
        match p
            .file_name()
            .and_then(|n| n.rsplit_once('.'))
            .map(|(_, e)| e)
        {
            Some("efi") => "application/efi",
            _ => "application/octet-stream",
        }
    }
    let cfg = Config {
        content_types: by_extension,
        ..Config::default()
    };
    let (out, _) = drive(&get("/boot/a.efi"), &mut || 100, 4096, cfg);
    assert_eq!(
        parse_responses(&out, &[])[0].header("Content-Type"),
        Some("application/efi")
    );
    let (out, _) = drive(&get("/big.wim"), &mut || 100, 4096, cfg);
    assert_eq!(
        parse_responses(&out, &[])[0].header("Content-Type"),
        Some("application/octet-stream")
    );
}

struct Failing {
    mode: u8,
}

impl FileProvider for Failing {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        if self.mode == 0 {
            Err(io::Error::other("boom"))
        } else {
            Ok(Some(100))
        }
    }
    fn read_at(&self, _: &SafePath, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        match self.mode {
            1 if off >= 40 => Err(io::Error::other("disk gone")),
            2 if off >= 40 => Ok(0), // file shrank
            _ => {
                let n = buf
                    .len()
                    .min(40usize.saturating_sub(usize::try_from(off).unwrap()).max(1));
                buf[..n].fill(7);
                Ok(n)
            }
        }
    }
}

#[test]
fn provider_faults() {
    let mut s = Session::new(Failing { mode: 0 }, Config::default());
    s.feed(&get("/x"));
    let mut buf = [0u8; 1024];
    let n = s.poll_transmit(&mut buf).unwrap();
    assert!(buf[..n].starts_with(b"HTTP/1.1 500"));
    assert!(s.should_close());
    // Failure mid-body: the error surfaces and the session is closed, nothing more is produced.
    for mode in [1u8, 2] {
        let mut s = Session::new(Failing { mode }, Config::default());
        s.feed(&get("/x"));
        let mut failed = false;
        for _ in 0..1000 {
            if s.poll_transmit(&mut buf).is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed, "mode {mode}: the fault must surface as an error");
        assert!(s.should_close());
        assert!(!s.has_output());
        assert_eq!(s.poll_transmit(&mut buf).unwrap(), 0);
        assert_eq!(
            s.feed(b"GET / HTTP/1.1\r\n\r\n"),
            18,
            "input after abort is discarded"
        );
    }
}

#[test]
fn backpressure_feed_returns_partial_counts() {
    let mut s = Session::new(files(), Config::default());
    // A big pipeline: feed returns less than offered once the buffer is full, nothing is lost.
    let one = get("/big.wim");
    let n_req = 3000;
    let input: Vec<u8> = one
        .iter()
        .copied()
        .cycle()
        .take(one.len() * n_req)
        .collect();
    let mut pos = 0;
    let mut responses = 0usize;
    let mut buf = vec![0u8; 65536];
    let mut partial_seen = false;
    while pos < input.len() || s.has_output() {
        if pos < input.len() {
            let n = s.feed(&input[pos..]);
            partial_seen |= n < input.len() - pos;
            pos += n;
        }
        let mut total = 0;
        while s.has_output() {
            total += s.poll_transmit(&mut buf).unwrap();
            if total >= 10 * BIG_LEN {
                break;
            }
        }
        responses += total;
        if responses > n_req * (BIG_LEN + 200) {
            break;
        }
    }
    assert!(partial_seen);
    assert_eq!(pos, input.len());
}

#[test]
fn response_ending_exactly_at_buffer_end_still_starts_the_next_one() {
    let mut input = Vec::new();
    input.extend(get("/sp%20ace.efi"));
    input.extend(get("/sp%20ace.efi"));
    let (want, _) = drive_whole(&input);
    let first = want.len() / 2;
    // Output buffers sized so the first response ends exactly on a buffer boundary.
    for outbuf in [first, first / 2, first / 3, 1] {
        if outbuf == 0 || first % outbuf != 0 {
            continue;
        }
        let (got, _) = drive(&input, &mut || usize::MAX / 2, outbuf, Config::default());
        assert_eq!(got, want, "outbuf={outbuf}");
    }
}

#[test]
fn bare_lf_head_is_refused_without_waiting_for_a_terminator() {
    // No CRLF CRLF ever arrives here, so only the early check can answer.
    for bytes in [
        &b"GET / HTTP/1.1\nHost: h\n\n"[..],
        b"GET / HTTP/1.1\nHost: h\n",
        b"\n",
    ] {
        let (out, closed) = drive_whole(bytes);
        assert_eq!(parse_responses(&out, &[])[0].status, 400, "{bytes:?}");
        assert!(closed);
    }
}

/// `resp.date`: no time, no `Date` (RFC 9110 6.6.1 paragraph 7); with a time, every 2xx, 3xx, 4xx and 5xx
/// response carries it (paragraph 6), formatted by `format_http_date`.
#[test]
fn date_is_sent_only_when_the_caller_supplies_a_time() {
    let run = |time: Option<u64>, req: &str| {
        let mut s = Session::new(files(), Config::default());
        s.set_time(time);
        s.feed(req.as_bytes());
        let mut buf = vec![0u8; 8192];
        let n = s.poll_transmit(&mut buf).unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    };
    let ok = "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n";
    let missing = "GET /nope HTTP/1.1\r\nHost: h\r\n\r\n";
    let bad = "GET /x HTTP/1.1\r\n\r\n";
    for req in [ok, missing, bad] {
        assert!(!run(None, req).contains("\r\nDate:"), "{req}");
        let r = run(Some(784_111_777), req);
        assert!(
            r.contains("\r\nDate: Sun, 06 Nov 1994 08:49:37 GMT\r\n"),
            "{r}"
        );
    }
    // A time the formatter cannot represent sends no Date.
    assert!(!run(Some(u64::MAX), ok).contains("\r\nDate:"));
}

/// A provider that says it read more than the buffer it was given holds.
struct Overclaims(Option<FileInfo>);

impl FileProvider for Overclaims {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(10))
    }
    fn file_info(&self, _: &SafePath) -> io::Result<Option<FileInfo>> {
        Ok(self.0.clone())
    }
    fn read_at(&self, _: &SafePath, _: u64, buf: &mut [u8]) -> io::Result<usize> {
        Ok(buf.len() + 1)
    }
}

/// Under each of the three ways content ends, it is an error and the connection is dropped, not a
/// panic.
#[test]
fn hostile_panic_a_provider_that_claims_more_than_it_was_asked_for_is_an_error() {
    for (info, version) in [
        (FileInfo::new(10), "1.1"),
        (FileInfo::unknown_length(), "1.1"),
        (FileInfo::unknown_length(), "1.0"),
    ] {
        let mut s = Session::new(Overclaims(Some(info)), Config::default());
        s.feed(format!("GET /a HTTP/{version}\r\nHost: h\r\n\r\n").as_bytes());
        let mut buf = [0u8; 512];
        let error = s.poll_transmit(&mut buf).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{version}");
        assert!(s.should_close() && !s.has_output());
    }
}
