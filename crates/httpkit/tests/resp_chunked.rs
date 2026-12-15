//! `resp.chunked`: content whose length is not known before the head is chunked to HTTP/1.1 and
//! delimited by the close to HTTP/1.0.

use std::cell::Cell;
use std::io;
use std::rc::Rc;

use httpkit::client::{ClientConnection, ClientLimits, RequestSpec};
use httpkit::{CloseStage, Config, FileInfo, FileProvider, SafePath, Session};

/// Content of unknown length, handed out at most `step` octets a read.
#[derive(Clone, Default)]
struct Stream {
    data: Vec<u8>,
    step: usize,
    /// Fail instead of reading at or past this offset.
    fail_at: Option<usize>,
    etag: Option<&'static str>,
    /// Left in `FileInfo::len`, which the session must not look at.
    stale_len: u64,
    reads: Rc<Cell<usize>>,
}

impl Stream {
    fn new(data: &[u8], step: usize) -> Self {
        Self {
            data: data.to_vec(),
            step,
            ..Self::default()
        }
    }
}

impl FileProvider for Stream {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        panic!("the session asks file_info only")
    }

    fn file_info(&self, _: &SafePath) -> io::Result<Option<FileInfo>> {
        let mut info = FileInfo::unknown_length();
        info.len = self.stale_len;
        Ok(Some(match self.etag {
            Some(e) => info.with_etag(e),
            None => info,
        }))
    }

    fn read_at(&self, _: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.reads.set(self.reads.get() + 1);
        let at = usize::try_from(offset).unwrap();
        if self.fail_at.is_some_and(|f| at >= f) {
            return Err(io::Error::other("gone"));
        }
        let rest = self.data.get(at..).unwrap_or_default();
        let n = rest.len().min(self.step).min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

/// Feeds `input` and drains through a buffer of `size`.
fn run(session: &mut Session<Stream>, input: &[u8], size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0; size];
    let mut rest = input;
    loop {
        rest = &rest[session.feed(rest)..];
        while session.has_output() {
            let n = session.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
        if rest.is_empty() {
            return out;
        }
    }
}

fn get(fields: &str) -> Vec<u8> {
    format!("GET /f HTTP/1.1\r\nHost: h\r\n{fields}\r\n").into_bytes()
}

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
    Transfer-Encoding: chunked\r\n\r\n";
const BODY: &str = "4\r\nabcd\r\n4\r\nefgh\r\n2\r\nij\r\n0\r\n\r\n";

#[test]
fn resp_chunked_http_1_1_frames_each_read_and_keeps_the_connection() {
    for size in [1, 2, 3, 5, 64, 100_000] {
        let mut session = Session::new(Stream::new(b"abcdefghij", 4), Config::default());
        let mut input = get("");
        input.extend(get(""));
        let out = run(&mut session, &input, size);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{HEAD}{BODY}{HEAD}{BODY}"),
            "buffer of {size}"
        );
        assert!(!session.should_close());
        assert_eq!(session.close_stage(), CloseStage::Open);
    }
}

#[test]
fn resp_chunked_empty_content_is_the_last_chunk_alone() {
    let mut session = Session::new(Stream::new(b"", 4), Config::default());
    let out = run(&mut session, &get(""), 64);
    assert_eq!(out, format!("{HEAD}0\r\n\r\n").into_bytes());
    assert!(!session.should_close());
}

#[test]
fn resp_chunked_connection_close_is_still_chunked() {
    let mut session = Session::new(Stream::new(b"abcdefghij", 4), Config::default());
    let mut input = get("Connection: close\r\n");
    input.extend(get(""));
    let out = String::from_utf8(run(&mut session, &input, 7)).unwrap();
    let head = HEAD.replace("chunked\r\n", "chunked\r\nConnection: close\r\n");
    assert_eq!(out, format!("{head}{BODY}"));
    assert!(session.should_close());
}

#[test]
fn resp_chunked_a_minor_version_above_one_is_chunked_too() {
    let mut session = Session::new(Stream::new(b"abcdefghij", 4), Config::default());
    let out = run(&mut session, b"GET /f HTTP/1.2\r\nHost: h\r\n\r\n", 64);
    assert_eq!(out, format!("{HEAD}{BODY}").into_bytes());
}

#[test]
fn resp_chunked_http_1_0_is_delimited_by_the_close_even_when_it_asks_to_stay() {
    const CLOSE_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
        Connection: close\r\n\r\n";
    for fields in ["", "Connection: keep-alive\r\n"] {
        // 40 makes the last content fill the buffer exactly for one of these.
        for size in [1, 3, 40, CLOSE_HEAD.len() + 10, 100_000] {
            let mut session = Session::new(Stream::new(b"abcdefghij", 4), Config::default());
            let one = format!("GET /f HTTP/1.0\r\n{fields}\r\n");
            let out = run(&mut session, format!("{one}{one}").as_bytes(), size);
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!("{CLOSE_HEAD}abcdefghij"),
                "{fields:?}, buffer of {size}"
            );
            assert!(session.should_close());
            assert_eq!(session.close_stage(), CloseStage::HalfClose);
        }
    }
}

#[test]
fn resp_chunked_head_has_the_fields_of_get_and_reads_nothing() {
    for (request, want, closes) in [
        (
            &b"HEAD /f HTTP/1.1\r\nHost: h\r\n\r\n"[..],
            HEAD.to_owned(),
            false,
        ),
        (
            b"HEAD /f HTTP/1.0\r\nConnection: keep-alive\r\n\r\n",
            HEAD.replace("Transfer-Encoding: chunked", "Connection: close"),
            true,
        ),
    ] {
        let provider = Stream::new(b"abc", 4);
        let reads = Rc::clone(&provider.reads);
        let mut session = Session::new(provider, Config::default());
        let out = run(&mut session, request, 64);
        assert_eq!(String::from_utf8(out).unwrap(), want);
        assert_eq!((session.should_close(), reads.get()), (closes, 0));
    }
}

#[test]
fn resp_chunked_range_is_ignored_and_preconditions_are_not() {
    let mut provider = Stream::new(b"abcdefghij", 4);
    provider.etag = Some("\"v1\"");
    provider.stale_len = 5;
    let tagged = HEAD.replace("chunked\r\n", "chunked\r\nETag: \"v1\"\r\n");
    for fields in [
        "Range: bytes=0-1\r\n",
        "Range: bytes=100-\r\n",
        "Range: bytes=0-1\r\nIf-Range: \"v1\"\r\n",
    ] {
        let mut session = Session::new(provider.clone(), Config::default());
        let out = run(&mut session, &get(fields), 64);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("{tagged}{BODY}"),
            "{fields:?}"
        );
    }
    let mut session = Session::new(provider, Config::default());
    let out = run(&mut session, &get("If-None-Match: \"v1\"\r\n"), 64);
    assert_eq!(out, b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\n\r\n");
}

#[test]
fn resp_chunked_a_read_failure_never_looks_like_the_end() {
    for (request, head, sent) in [
        (get(""), HEAD.len(), "4\r\nabcd\r\n"),
        (b"GET /f HTTP/1.0\r\n\r\n".to_vec(), 0, "abcd"),
    ] {
        let mut provider = Stream::new(b"abcdefghij", 4);
        provider.fail_at = Some(4);
        let mut session = Session::new(provider, Config::default());
        assert_eq!(session.feed(&request), request.len());
        let mut out = Vec::new();
        // One octet at a time, so everything before the failure has been handed out.
        let mut buf = [0];
        let error = (0..1000).find_map(|_| match session.poll_transmit(&mut buf) {
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                None
            }
            Err(e) => Some(e),
        });
        assert_eq!(error.map(|e| e.kind()), Some(io::ErrorKind::Other));
        let out = String::from_utf8(out).unwrap();
        assert!(out.ends_with(&format!("\r\n\r\n{sent}")), "{out}");
        if head != 0 {
            assert_eq!(out.len(), head + sent.len());
        }
        assert!(session.should_close() && !session.has_output());
        assert_eq!(session.close_stage(), CloseStage::Close);
    }
}

#[test]
fn resp_chunked_a_refused_header_sends_none_of_the_content() {
    let provider = Stream::new(b"abc", 4);
    let reads = Rc::clone(&provider.reads);
    let config = Config {
        content_types: |_| "bad\r\nvalue",
        ..Config::default()
    };
    let mut session = Session::new(provider, config);
    let out = run(&mut session, &get(""), 64);
    assert_eq!(
        out,
        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(reads.get(), 0);
}

#[test]
fn resp_chunked_large_content_is_read_whole_by_the_client() {
    let data: Vec<u8> = (0..100_000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let mut session = Session::new(Stream::new(&data, usize::MAX), Config::default());
    let mut client = ClientConnection::new(ClientLimits {
        max_body: 1 << 20,
        ..ClientLimits::default()
    });
    client
        .send_request(&RequestSpec {
            method: "GET",
            target: "/f",
            host: "h",
            headers: &[],
            body: b"",
        })
        .unwrap();
    let mut buf = [0; 1000];
    let n = client.poll_transmit(&mut buf);
    let out = run(&mut session, &buf[..n], 1000);
    // Chunks are bounded, whatever the provider would hand out at once.
    assert!(out[HEAD.len()..].starts_with(b"2000\r\n"));
    client.feed(&out).unwrap();
    let response = client.poll_response().expect("complete");
    assert_eq!(response.body, data);
    assert!(client.is_reusable());
}
