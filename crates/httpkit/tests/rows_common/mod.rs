//! Shared by the `rows_*` suites: run one stream of bytes through a session, under either body
//! policy, over a provider the test names.
#![allow(dead_code, missing_docs)]

use std::io;

use httpkit::{
    BodyPolicy, ChunkedLimits, Config, FileInfo, FileProvider, MemoryFiles, SafePath, Session,
};

/// Both things a session can do with request content.
pub fn policies() -> [BodyPolicy; 2] {
    [
        BodyPolicy::Refuse,
        BodyPolicy::Drain(ChunkedLimits::default()),
    ]
}

/// Feeds all of `input`, draining output as it goes; returns the output and `should_close`.
pub fn run_with<P: FileProvider>(
    provider: P,
    cfg: Config,
    policy: BodyPolicy,
    input: &[u8],
) -> (Vec<u8>, bool) {
    let mut s = Session::new(provider, cfg);
    s.set_body_policy(policy);
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    let mut pos = 0;
    for _ in 0..100_000 {
        pos += s.feed(&input[pos..]);
        while s.has_output() {
            let n = s.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..n]);
        }
        if pos == input.len() {
            return (out, s.should_close());
        }
    }
    panic!("no progress");
}

pub fn files() -> MemoryFiles {
    let mut f = MemoryFiles::new();
    f.insert("/a.txt", (0..100u8).collect());
    f.insert("/dir/a.txt", b"inside".to_vec());
    f
}

pub fn run(input: &[u8]) -> (Vec<u8>, bool) {
    run_with(files(), Config::default(), BodyPolicy::Refuse, input)
}

/// A provider that must never be asked for anything.
pub struct Untouchable;

impl FileProvider for Untouchable {
    fn file_len(&self, path: &SafePath) -> io::Result<Option<u64>> {
        panic!("file_len({})", path.to_url_path())
    }
    fn read_at(&self, path: &SafePath, _: u64, _: &mut [u8]) -> io::Result<usize> {
        panic!("read_at({})", path.to_url_path())
    }
}

/// A file that has a validator and whose content must never be read.
pub struct HeadOnly;

impl FileProvider for HeadOnly {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Ok(Some(100))
    }
    fn file_info(&self, _: &SafePath) -> io::Result<Option<FileInfo>> {
        Ok(Some(FileInfo::new(100).with_etag("\"v1\"")))
    }
    fn read_at(&self, _: &SafePath, _: u64, _: &mut [u8]) -> io::Result<usize> {
        panic!("content was read for a response that has none")
    }
}

/// Every provider failure before the head.
pub struct Broken;

impl FileProvider for Broken {
    fn file_len(&self, _: &SafePath) -> io::Result<Option<u64>> {
        Err(io::Error::other("secret detail"))
    }
    fn read_at(&self, _: &SafePath, _: u64, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("secret detail"))
    }
}

/// The head (through the empty line) and what follows it, for the first response of `out`.
pub fn split_head(out: &[u8]) -> (&str, &[u8]) {
    let end = out
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a complete head")
        + 4;
    (std::str::from_utf8(&out[..end]).unwrap(), &out[end..])
}

pub fn field<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").find_map(|l| {
        let (n, v) = l.split_once(": ")?;
        n.eq_ignore_ascii_case(name).then_some(v)
    })
}

pub fn request(method: &str, target: &str, version: &str, fields: &str) -> Vec<u8> {
    format!("{method} {target} HTTP/{version}\r\nHost: h\r\n{fields}\r\n").into_bytes()
}

pub fn get(target: &str, fields: &str) -> Vec<u8> {
    request("GET", target, "1.1", fields)
}
