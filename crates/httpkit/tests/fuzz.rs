//! Seeded fuzzing (splitmix64). `HTTPKIT_FUZZ_ITERATIONS` scales every loop; failures print the seed
//! and iteration so they replay exactly.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;

use common::{SplitMix64, drive, drive_whole, get, iterations};
use httpkit::{Config, Limits, parse_head, sanitize_path};

const SEED: u64 = 0x5EED_0000_9E37_79B9;

const SEEDS: &[&str] = &[
    "GET /boot/a.efi HTTP/1.1\r\nHost: h\r\n\r\n",
    "HEAD /big.wim HTTP/1.1\r\nHost: 10.0.0.1:8080\r\nConnection: close\r\n\r\n",
    "GET /big.wim HTTP/1.1\r\nHost: [2001:db8::1]\r\nRange: bytes=10-99\r\nAccept: */*\r\n\r\n",
    "GET http://h/boot/a.efi?x=1 HTTP/1.0\r\nConnection: keep-alive\r\n\r\n",
    "GET /sp%20ace.efi HTTP/1.1\r\nHost: h\r\nUser-Agent: UefiHttpBoot/1.0\r\n\r\n",
];

fn mutate(rng: &mut SplitMix64, base: &str) -> Vec<u8> {
    let mut b = base.as_bytes().to_vec();
    let edits = 1 + rng.below(4);
    for _ in 0..edits {
        if b.is_empty() {
            break;
        }
        let i = rng.below(b.len() as u64) as usize;
        match rng.below(6) {
            0 => b[i] = rng.next() as u8,
            1 => {
                b.remove(i);
            }
            2 => b.insert(i, rng.next() as u8),
            3 => b.insert(i, b"\x0d\x0a :%\x5c/.\x09,=-"[rng.below(12) as usize]),
            4 => {
                let j = rng.below(b.len() as u64) as usize;
                b.swap(i, j);
            }
            _ => b.truncate(i.max(1)),
        }
    }
    b
}

#[test]
fn parser_never_panics_and_accepted_heads_hold_invariants() {
    let mut rng = SplitMix64(SEED);
    let limits = Limits::default();
    let mut accepted = 0u64;
    let n = iterations(100_000);
    for it in 0..n {
        let base = SEEDS[rng.below(SEEDS.len() as u64) as usize];
        let head = mutate(&mut rng, base);
        if let Ok(r) = parse_head(&head, &limits) {
            accepted += 1;
            let ctx = format!("seed={SEED:#x} it={it} head={head:?}");
            assert!(r.path.starts_with('/'), "{ctx}");
            assert!(head.ends_with(b"\r\n\r\n"), "{ctx}");
            assert!(head.is_ascii(), "{ctx}");
            assert!(
                !head
                    .windows(2)
                    .enumerate()
                    .any(|(i, w)| w == b"\r\r"
                        || (w[1] == b'\n' && (w[0] != b'\r')) && i < head.len()),
                "{ctx}"
            );
            assert!(
                !r.headers.iter().any(|(n, _)| n == "transfer-encoding"),
                "{ctx}"
            );
            assert!(
                r.header("content-length")
                    .is_none_or(|v| v.split(',').all(|x| x.trim().bytes().all(|c| c == b'0'))),
                "{ctx}"
            );
            // Whatever the parser accepts, the sandbox must never panic on.
            let _ = sanitize_path(&r.path);
        }
    }
    assert!(
        accepted > n / 100,
        "mutation too destructive: {accepted}/{n}"
    );
}

#[test]
fn parser_survives_pure_noise() {
    let mut rng = SplitMix64(SEED ^ 1);
    for _ in 0..iterations(50_000) {
        let len = rng.below(300) as usize;
        let mut v: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if rng.below(2) == 0 {
            v.extend_from_slice(b"\r\n\r\n");
        }
        let _ = parse_head(&v, &Limits::default());
    }
}

#[test]
fn session_output_is_independent_of_fragmentation() {
    let mut rng = SplitMix64(SEED ^ 2);
    for it in 0..iterations(3_000) {
        let mut input = Vec::new();
        for _ in 0..=rng.below(3) {
            if rng.below(3) == 0 {
                input.extend(get("/boot/a.efi"));
            } else {
                let base = SEEDS[rng.below(SEEDS.len() as u64) as usize];
                input.extend(mutate(&mut rng, base));
            }
        }
        let (want, want_closed) = drive_whole(&input);
        // Output is always a sequence of well-formed responses.
        assert!(want.is_empty() || want.starts_with(b"HTTP/1.1 "));
        let frag = 1 + rng.below(9) as usize;
        let outbuf = 1 + rng.below(40) as usize;
        let mut k = 0usize;
        let (got, closed) = drive(
            &input,
            &mut || {
                k += 1;
                1 + (k * 7919 + frag) % (frag + 3)
            },
            outbuf,
            Config::default(),
        );
        assert_eq!(
            (got.len(), closed),
            (want.len(), want_closed),
            "seed={SEED:#x} it={it} {input:?}"
        );
        // HEAD responses have no body bytes, so compare raw bytes, not parsed responses.
        assert_eq!(got, want, "seed={SEED:#x} it={it}");
    }
}
