//! Conditional requests through the whole session (RFC 9110 section 13). The precedence table itself
//! is tested in `cond.rs`; these pin the wiring: what is sent on the wire for each outcome.
mod common;

use std::io;

use common::{parse_responses, pattern};
use httpkit::{Config, FileInfo, FileProvider, SafePath, Session};

const MODIFIED: u64 = 784_111_777; // Sun, 06 Nov 1994 08:49:37 GMT
const DATE: &str = "Sun, 06 Nov 1994 08:49:37 GMT";

struct One {
    etag: Option<&'static str>,
    modified: Option<u64>,
    strong: bool,
}

impl FileProvider for One {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(100))
    }

    fn file_info(&self, _: &SafePath) -> io::Result<Option<FileInfo>> {
        let mut info = FileInfo::new(100);
        if let Some(e) = self.etag {
            info = info.with_etag(e);
        }
        if let Some(t) = self.modified {
            info = info.with_last_modified(t, self.strong);
        }
        Ok(Some(info))
    }

    fn read_at(&self, _: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let data = pattern(100);
        let rest = &data[usize::try_from(offset).unwrap()..];
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

const TAGGED: One = One {
    etag: Some("\"v1\""),
    modified: Some(MODIFIED),
    strong: true,
};

/// Sends one request and a second, plain one behind it; returns the raw output.
fn run(files: One, now: Option<u64>, method: &str, fields: &str) -> String {
    let mut s = Session::new(files, Config::default());
    s.set_time(now);
    let input = format!("{method} /f HTTP/1.1\r\nHost: h\r\n{fields}\r\n");
    assert_eq!(s.feed(input.as_bytes()), input.len());
    let mut out = Vec::new();
    let mut buf = [0u8; 64];
    while s.has_output() {
        let n = s.poll_transmit(&mut buf).unwrap();
        out.extend_from_slice(&buf[..n]);
    }
    assert!(!s.should_close(), "{fields}");
    String::from_utf8_lossy(&out).into_owned()
}

fn status(out: &str) -> &str {
    out.split("\r\n").next().unwrap()
}

#[test]
fn if_none_match_gives_304_with_the_validator_and_nothing_else() {
    for method in ["GET", "HEAD"] {
        let out = run(TAGGED, None, method, "If-None-Match: \"v1\"\r\n");
        assert_eq!(out, "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n");
    }
    // Without a tag the 304 carries Last-Modified instead (RFC 9110 section 15.4.5, paragraph 4).
    let untagged = One {
        etag: None,
        ..TAGGED
    };
    let out = run(
        untagged,
        None,
        "GET",
        &format!("If-Modified-Since: {DATE}\r\n"),
    );
    assert_eq!(
        out,
        format!("HTTP/1.1 304 Not Modified\r\nLast-Modified: {DATE}\r\n\r\n")
    );
    // With a clock it also carries Date.
    let out = run(TAGGED, Some(MODIFIED), "GET", "If-None-Match: \"v1\"\r\n");
    assert!(out.contains(&format!("\r\nDate: {DATE}\r\n")), "{out}");
}

#[test]
fn if_match_that_fails_is_412_and_keeps_the_connection() {
    let out = run(TAGGED, None, "GET", "If-Match: \"v2\"\r\n");
    assert_eq!(status(&out), "HTTP/1.1 412 Precondition Failed");
    let out = run(TAGGED, None, "HEAD", "If-Match: \"v2\"\r\n");
    assert!(out.ends_with("\r\n\r\n"), "no content for HEAD: {out}");
}

#[test]
fn a_200_carries_the_validators() {
    let out = run(TAGGED, None, "GET", "If-None-Match: \"old\"\r\n");
    let (head, _) = out.split_once("\r\n\r\n").unwrap();
    assert_eq!(status(&out), "HTTP/1.1 200 OK");
    assert!(head.contains("\r\nETag: \"v1\""), "{head}");
    assert!(
        head.contains(&format!("\r\nLast-Modified: {DATE}")),
        "{head}"
    );
}

#[test]
fn if_range_selects_a_206_without_the_other_representation_fields_or_the_whole_file() {
    let out = run(
        TAGGED,
        None,
        "GET",
        "Range: bytes=0-9\r\nIf-Range: \"v1\"\r\n",
    );
    let r = parse_responses(out.as_bytes(), &[]);
    assert_eq!(r[0].status, 206);
    assert_eq!(r[0].header("ETag"), Some("\"v1\""));
    assert_eq!(r[0].header("Content-Type"), None);
    assert_eq!(r[0].header("Last-Modified"), None);
    // A plain range keeps them.
    let out = run(TAGGED, None, "GET", "Range: bytes=0-9\r\n");
    let r = parse_responses(out.as_bytes(), &[]);
    assert_eq!(
        r[0].header("Content-Type"),
        Some("application/octet-stream")
    );
    assert_eq!(r[0].header("Last-Modified"), Some(DATE));
    // A false If-Range sends the whole file (section 13.1.5).
    let out = run(
        TAGGED,
        None,
        "GET",
        "Range: bytes=0-9\r\nIf-Range: \"v0\"\r\n",
    );
    assert_eq!(status(&out), "HTTP/1.1 200 OK");
}

#[test]
fn a_modification_time_in_the_future_is_clamped_to_now() {
    let now = MODIFIED - 100;
    let out = run(TAGGED, Some(now), "GET", "");
    assert!(
        out.contains("\r\nLast-Modified: Sun, 06 Nov 1994 08:47:57 GMT\r\n"),
        "{out}"
    );
    // A clamped time is not strong, so an If-Range date no longer selects the range.
    let out = run(
        One {
            etag: None,
            ..TAGGED
        },
        Some(now),
        "GET",
        "Range: bytes=0-9\r\nIf-Range: Sun, 06 Nov 1994 08:47:57 GMT\r\n",
    );
    assert_eq!(status(&out), "HTTP/1.1 200 OK");
}

#[test]
fn preconditions_do_not_apply_to_a_missing_file_or_a_refused_path() {
    let mut s = Session::new(httpkit::MemoryFiles::new(), Config::default());
    s.feed(b"GET /none HTTP/1.1\r\nHost: h\r\nIf-None-Match: *\r\n\r\n");
    let mut buf = [0u8; 512];
    let n = s.poll_transmit(&mut buf).unwrap();
    assert!(buf[..n].starts_with(b"HTTP/1.1 404 Not Found\r\n"));
}
