//! Helpers for the `hostile_*` suites: a xorshift generator, a connection driver that records how
//! much input was taken, and a status extractor.
#![allow(dead_code, missing_docs)]

use httpkit::{Config, FileProvider, MemoryFiles, Session};

/// xorshift64* (Marsaglia / Vigna); the state must be non-zero.
pub struct Xorshift(pub u64);

impl Xorshift {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n as u64)).unwrap()
    }
}

pub fn iterations(default: u64) -> u64 {
    std::env::var("HTTPKIT_FUZZ_ITERATIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// What a connection did with a stream of input.
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    pub out: Vec<u8>,
    pub closed: bool,
    /// Bytes the session reported as taken, over the whole run.
    pub taken: usize,
}

/// Feeds `input` cut at the cumulative offsets in `cuts` (the last chunk is the rest), draining
/// through an `outbuf`-byte buffer after every `feed`. Never panics on `feed` returning short:
/// the remainder of the chunk is offered again after draining.
pub fn run_cuts<P: FileProvider>(
    provider: P,
    cfg: Config,
    input: &[u8],
    cuts: &[usize],
    outbuf: usize,
) -> Run {
    let mut s = Session::new(provider, cfg);
    let mut out = Vec::new();
    let mut buf = vec![0u8; outbuf];
    let mut taken = 0usize;
    let mut bounds: Vec<usize> = cuts.iter().copied().filter(|&c| c < input.len()).collect();
    bounds.push(input.len());
    let mut pos = 0usize;
    for end in bounds {
        let mut spins = 0u32;
        while pos < end {
            let n = s.feed(&input[pos..end]);
            pos += n;
            taken += n;
            while s.has_output() {
                let k = s
                    .poll_transmit(&mut buf)
                    .expect("memory provider cannot fail");
                out.extend_from_slice(&buf[..k]);
            }
            if n == 0 {
                spins += 1;
                assert!(spins < 8, "feed took nothing and nothing drained");
            }
        }
        while s.has_output() {
            let k = s
                .poll_transmit(&mut buf)
                .expect("memory provider cannot fail");
            out.extend_from_slice(&buf[..k]);
        }
    }
    Run {
        out,
        closed: s.should_close(),
        taken,
    }
}

pub fn small_files() -> MemoryFiles {
    let mut f = MemoryFiles::new();
    f.insert(
        "/boot/a.efi",
        (0..1000u32).map(|i| (i % 251) as u8).collect(),
    );
    f.insert(
        "/big.wim",
        (0..100_000u32).map(|i| (i % 251) as u8).collect(),
    );
    f.insert("/empty.bin", Vec::new());
    f.insert("/x", b"x".to_vec());
    f
}

pub fn run_one_shot(input: &[u8]) -> Run {
    run_cuts(small_files(), Config::default(), input, &[], 64 * 1024)
}

/// The status codes of a sequence of whole responses. A head directly followed by another
/// `HTTP/1.1 ` status line answers HEAD (no body bytes); otherwise `Content-Length` bytes follow.
/// Panics on a torn response.
pub fn statuses(mut bytes: &[u8]) -> Vec<u16> {
    let mut v = Vec::new();
    while !bytes.is_empty() {
        let end = bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("unterminated response head")
            + 4;
        let text = std::str::from_utf8(&bytes[..end - 4]).unwrap();
        let mut lines = text.split("\r\n");
        let first = lines.next().unwrap();
        assert!(first.starts_with("HTTP/1.1 "), "{first}");
        let code: u16 = first[9..12].parse().unwrap();
        let cl: usize = lines
            .filter_map(|l| l.strip_prefix("Content-Length: "))
            .map(|v| v.parse::<usize>().unwrap())
            .next()
            .unwrap_or(0);
        let rest = &bytes[end..];
        let body = if rest.is_empty() || rest.starts_with(b"HTTP/1.1 ") {
            0
        } else {
            cl
        };
        assert!(rest.len() >= body, "short response body");
        v.push(code);
        bytes = &rest[body..];
    }
    v
}
