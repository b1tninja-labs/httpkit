//! `hostile.amplify`: the fixed errors have a stated size bound (`docs/limits.md`), a `206` or
//! `416` reads and sends no more than its one range, and no value parser returns more than it was
//! given.
#![allow(missing_docs)]

mod hostile_common;
mod hostile_shared_corpus;
mod hostile_shared_lex;

use std::cell::Cell;
use std::io;
use std::rc::Rc;

use hostile_shared_corpus::{
    extracted_chunked, files, hdr_fixtures, request_fixtures, small_limits,
};
use httpkit::request::parse_authority;
use httpkit::{
    ChunkedDecoder, ChunkedLimits, Config, FileProvider, Host, Limits, MAX_HTTP_DATE_SECS,
    MemoryFiles, SafePath, Session, parse_head, sanitize_path,
};

/// The stated bound: no response with a status of 400 or more is longer than this. A refusal
/// needs at least one octet of input, so this is also the multiple of the request.
const FIXED_ERROR_MAX: usize = 256;

fn serve<P: FileProvider>(provider: P, limits: Limits, input: &[u8]) -> Vec<u8> {
    let cfg = Config {
        limits,
        ..Config::default()
    };
    let mut s = Session::new(provider, cfg);
    // The longest head this server writes carries a `Date`.
    s.set_time(Some(MAX_HTTP_DATE_SECS));
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let mut pos = 0;
    loop {
        pos += s.feed(&input[pos..]);
        while s.has_output() {
            let n = s.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
        if pos >= input.len() {
            return out;
        }
    }
}

/// `(status, octets)` of each response; a head followed directly by a status line or by nothing
/// is an answer to HEAD.
fn sizes(mut bytes: &[u8]) -> Vec<(u16, usize)> {
    let mut v = Vec::new();
    while !bytes.is_empty() {
        let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let head = std::str::from_utf8(&bytes[..end]).unwrap();
        let status: u16 = head[9..12].parse().unwrap();
        let length: usize = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |n| n.parse().unwrap());
        let rest = &bytes[end..];
        let body = if rest.is_empty() || rest.starts_with(b"HTTP/1.1 ") {
            0
        } else {
            length
        };
        v.push((status, end + body));
        bytes = &rest[body..];
    }
    v
}

struct Failing;

impl FileProvider for Failing {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Err(io::Error::other("disk"))
    }

    fn read_at(&self, _: &SafePath, _: u64, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("disk"))
    }
}

#[test]
fn hostile_amplify_every_fixed_error_is_within_the_stated_bound() {
    let small = small_limits();
    let mut inputs: Vec<(Vec<u8>, Limits)> = request_fixtures()
        .into_iter()
        .map(|f| (f.bytes, Limits::default()))
        .chain(hdr_fixtures(&small).into_iter().map(|f| (f.bytes, small)))
        .collect();
    for short in [
        &b"\n"[..],
        b"\r\n\r\n",
        b"X\r\n\r\n",
        b"POST / HTTP/1.1\r\nHost:h\r\n\r\n",
        b"GET /nope HTTP/1.0\r\nConnection:keep-alive\r\n\r\n",
        b"GET /x HTTP/1.0\r\nConnection:keep-alive\r\nRange:bytes=9-\r\n\r\n",
    ] {
        inputs.push((short.to_vec(), Limits::default()));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (input, limits) in &inputs {
        let out = serve(files(), *limits, input);
        let mut errors = 0;
        for (status, len) in sizes(&out) {
            if status >= 400 {
                seen.insert(status);
                errors += len;
                assert!(len <= FIXED_ERROR_MAX, "{status}: {len}");
            }
        }
        assert!(errors <= FIXED_ERROR_MAX * input.len(), "{input:?}");
    }
    let out = serve(
        Failing,
        Limits::default(),
        b"GET /x HTTP/1.1\r\nHost:h\r\n\r\n",
    );
    for (status, len) in sizes(&out) {
        seen.insert(status);
        assert!(len <= FIXED_ERROR_MAX, "{status}: {len}");
    }
    // Every error status the server can emit was measured.
    let all = [400, 404, 405, 414, 416, 431, 500, 501, 505];
    assert_eq!(seen.into_iter().collect::<Vec<u16>>(), all);
}

/// Counts the octets the session asks its provider for.
struct Counting {
    files: MemoryFiles,
    read: Rc<Cell<usize>>,
}

impl FileProvider for Counting {
    fn file_len(&self, p: &SafePath) -> io::Result<Option<u64>> {
        self.files.file_len(p)
    }

    fn read_at(&self, p: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.files.read_at(p, offset, buf)?;
        self.read.set(self.read.get() + n);
        Ok(n)
    }
}

const LEN: usize = 100_000;

/// Returns status, response head, body length and the octets read from the file.
fn ranged(range: &str) -> (u16, String, usize, usize) {
    let mut memory = MemoryFiles::new();
    memory.insert("/big", vec![b'z'; LEN]);
    let provider = Counting {
        files: memory,
        read: Rc::new(Cell::new(0)),
    };
    let read = Rc::clone(&provider.read);
    let input = format!("GET /big HTTP/1.1\r\nHost: h\r\nRange: {range}\r\n\r\n");
    let out = serve(provider, Limits::default(), input.as_bytes());
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let head = String::from_utf8(out[..end].to_vec()).unwrap();
    let status = head[9..12].parse().unwrap();
    (status, head, out.len() - end, read.get())
}

#[test]
fn hostile_amplify_a_206_or_416_costs_one_range_however_many_are_asked_for() {
    // One range: exactly its octets are read and sent.
    for (range, n) in [
        ("bytes=0-0", 1),
        ("bytes=10-19", 10),
        ("bytes=-5", 5),
        ("bytes=99999-", 1),
        ("bytes=0-", LEN),
    ] {
        let (status, head, body, read) = ranged(range);
        assert_eq!((status, body, read), (206, n, n), "{range}");
        assert_eq!(head.matches("Content-Range:").count(), 1);
    }
    // Unsatisfiable: a fixed small answer and nothing read.
    for range in ["bytes=100000-", "bytes=-0"] {
        let (status, head, body, read) = ranged(range);
        assert_eq!((status, read), (416, 0), "{range}");
        assert!(head.len() + body <= FIXED_ERROR_MAX, "{range}");
    }
    // Many ranges, overlapping or not: the header is ignored, the file is sent once, and no
    // multipart framing is added.
    let mut tried = 0;
    for count in [2, 3, 50, 900] {
        for one in ["0-", "0-0", "0-99999"] {
            let set = format!("bytes={}", vec![one; count].join(","));
            if set.len() > 8000 {
                continue;
            }
            tried += 1;
            let (status, head, body, read) = ranged(&set);
            assert_eq!((status, body, read), (200, LEN, LEN), "{count} {one}");
            assert!(!head.contains("multipart") && !head.contains("Content-Range"));
            assert!(head.len() <= FIXED_ERROR_MAX);
        }
    }
    assert!(tried >= 11, "{tried}");
}

#[test]
fn hostile_amplify_no_value_parser_returns_more_than_it_was_given() {
    for f in request_fixtures() {
        if let Ok(r) = parse_head(&f.bytes, &Limits::default()) {
            let held: usize = r.path.len()
                + r.query.as_ref().map_or(0, String::len)
                + r.headers
                    .iter()
                    .map(|(n, v)| n.len() + v.len())
                    .sum::<usize>();
            assert!(held <= f.bytes.len(), "{}", f.name);
            if let Ok(safe) = sanitize_path(&r.path) {
                assert!(safe.to_url_path().len() <= r.path.len(), "{}", f.name);
            }
        }
        let text = String::from_utf8_lossy(&f.bytes);
        for word in text.split_ascii_whitespace() {
            if let Ok(Host::Name(n)) = parse_authority(word).map(|a| a.host) {
                assert!(n.len() <= word.len());
            }
        }
    }
    // One large chunk, so that the data outweighs the framing.
    let mut large = b"1000\r\n".to_vec();
    large.resize(large.len() + 4096, b'x');
    large.extend_from_slice(b"\r\n0\r\n\r\n");
    let mut decoder = ChunkedDecoder::new(ChunkedLimits::default());
    let mut body = Vec::new();
    let (used, _) = decoder.feed(&large, &mut body).unwrap();
    assert_eq!((used, body.len()), (large.len(), 4096));
    for f in extracted_chunked() {
        let mut d = ChunkedDecoder::new(ChunkedLimits::default());
        let mut out = Vec::new();
        let used = d.feed(&f.bytes, &mut out).map_or(f.bytes.len(), |(n, _)| n);
        let trailers: usize = d
            .trailers()
            .iter()
            .map(|t| t.name.len() + t.value.len())
            .sum();
        assert!(out.len() + trailers <= used, "{}", f.name);
    }
}
