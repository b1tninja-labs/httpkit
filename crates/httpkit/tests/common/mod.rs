//! Shared helpers: a fixture file set, a connection driver and a response splitter.
#![allow(dead_code, missing_docs)]

use httpkit::{Config, MemoryFiles, Session};

pub const A_EFI_LEN: usize = 1000;
pub const BIG_LEN: usize = 100_000;

pub fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

pub fn files() -> MemoryFiles {
    let mut f = MemoryFiles::new();
    f.insert("/boot/a.efi", pattern(A_EFI_LEN));
    f.insert("/big.wim", pattern(BIG_LEN));
    f.insert("/empty.bin", Vec::new());
    f.insert("/sp ace.efi", pattern(10));
    f
}

/// Feeds `input` in fragments sized by `sizes`, draining output through a `outbuf`-byte buffer
/// after every fragment. Returns everything sent and whether the session wants the connection closed.
pub fn drive(
    input: &[u8],
    sizes: &mut dyn FnMut() -> usize,
    outbuf: usize,
    cfg: Config,
) -> (Vec<u8>, bool) {
    let mut s = Session::new(files(), cfg);
    let mut out = Vec::new();
    let mut buf = vec![0u8; outbuf];
    let mut pos = 0;
    let mut guard = 0u32;
    while pos < input.len() {
        guard += 1;
        assert!(guard < 5_000_000, "driver made no progress");
        let end = (pos + sizes().max(1)).min(input.len());
        let n = s.feed(&input[pos..end]);
        pos += n;
        while s.has_output() {
            let k = s.poll_transmit(&mut buf).unwrap();
            out.extend_from_slice(&buf[..k]);
        }
    }
    (out, s.should_close())
}

pub fn drive_whole(input: &[u8]) -> (Vec<u8>, bool) {
    drive(input, &mut || usize::MAX / 2, 64 * 1024, Config::default())
}

#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn header(&self, n: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(n))
            .map(|(_, v)| v.as_str())
    }
}

/// Splits concatenated responses. `head_flags[i]` says response i answers HEAD (no body bytes).
pub fn parse_responses(mut bytes: &[u8], head_flags: &[bool]) -> Vec<Resp> {
    let mut v = Vec::new();
    while !bytes.is_empty() {
        let end = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("unterminated head")
            + 4;
        let text = std::str::from_utf8(&bytes[..end - 4]).unwrap();
        let mut lines = text.split("\r\n");
        let status_line = lines.next().unwrap();
        assert!(status_line.starts_with("HTTP/1.1 "), "{status_line}");
        let status: u16 = status_line[9..12].parse().unwrap();
        let headers: Vec<(String, String)> = lines
            .map(|l| {
                let (n, val) = l.split_once(": ").expect("header");
                (n.to_owned(), val.to_owned())
            })
            .collect();
        let cl: usize = headers
            .iter()
            .find(|(n, _)| n == "Content-Length")
            .map_or(0, |(_, v)| v.parse().unwrap());
        let head_only = head_flags.get(v.len()).copied().unwrap_or(false);
        let body_len = if head_only { 0 } else { cl };
        assert!(bytes.len() >= end + body_len, "short body");
        v.push(Resp {
            status,
            headers,
            body: bytes[end..end + body_len].to_vec(),
        });
        bytes = &bytes[end + body_len..];
    }
    v
}

pub fn get(path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: h\r\n\r\n").into_bytes()
}

/// splitmix64, the repository's seeded generator for fuzz tests.
pub struct SplitMix64(pub u64);

impl SplitMix64 {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

pub fn iterations(default: u64) -> u64 {
    std::env::var("HTTPKIT_FUZZ_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}
