//! `uri` and `redirect` over a seeded corpus: the claims of `hostile_shared_redirect`, on every
//! normal run. `HTTPKIT_FUZZ_ITERATIONS` scales the loops; a failure prints its input.
//! `cargo fuzz` runs the same claims (`fuzz/fuzz_targets/uri.rs` and `redirect.rs`).
#![allow(missing_docs)]
#![allow(clippy::cast_possible_truncation)] // test code: the sizes are tiny

mod common;
mod hostile_shared_redirect;

use common::{SplitMix64, iterations};

const SEED: u64 = 0x5EED_0000_3986_9110;

/// Pieces that the grammar turns on.
const PIECES: &[&[u8]] = &[
    b"http://",
    b"https:",
    b"HtTp:",
    b"//",
    b"/",
    b"\\",
    b".",
    b"..",
    b"%2e",
    b"%",
    b"@",
    b":",
    b"443",
    b"80",
    b"0",
    b"65536",
    b"?",
    b"#",
    b"[",
    b"]",
    b"::1",
    b"::ffff:1.2.3.4",
    b"v1.a",
    b"a.example",
    b"A.Example.",
    b" ",
    b"\t",
    b"\r",
    b"\n",
    b"\0",
    b"\x80",
    b";",
    b"=",
];

fn mutate(rng: &mut SplitMix64, base: &[u8], fixed: usize) -> Vec<u8> {
    let mut b = base.to_vec();
    for _ in 0..=rng.below(6) {
        let at = fixed + rng.below((b.len() - fixed + 1) as u64) as usize;
        match rng.below(4) {
            0 | 1 => {
                let piece = PIECES[rng.below(PIECES.len() as u64) as usize];
                b.splice(at..at, piece.iter().copied());
            }
            2 if at < b.len() => {
                b.remove(at);
            }
            3 if at < b.len() => b[at] = rng.next() as u8,
            _ => {}
        }
    }
    b
}

#[test]
fn hostile_uri_corpus() {
    const SEEDS: &[&str] = &[
        "http://a/b/c/d;p?q\n../../g",
        "https://a.example/d/e\n//other.example:443/x",
        "https://[::1]:8443/p?q#f\n?y",
        "http://a.example:80\nHTTPS://A.Example:0443/%2e%2e/",
        "https://a.example/\nhttps://user@b.example/",
    ];
    let mut rng = SplitMix64(SEED);
    for seed in SEEDS {
        hostile_shared_redirect::uri(seed.as_bytes());
    }
    for _ in 0..iterations(100_000) {
        let seed = SEEDS[rng.below(SEEDS.len() as u64) as usize];
        let input = mutate(&mut rng, seed.as_bytes(), 0);
        let shown = String::from_utf8_lossy(&input);
        let run = std::panic::catch_unwind(|| hostile_shared_redirect::uri(&input));
        assert!(run.is_ok(), "seed={SEED:#x} input={shown:?}");
    }
}

#[test]
fn hostile_redirect_corpus() {
    // The second octet and on: status chooser, then the `Location`.
    const LINES: &[&[u8]] = &[
        b"\x00/next",
        b"\x01next?q#f",
        b"\x02https://b.example/",
        b"\x03http://a.example/d",
        b"\x04//a.example:443/",
        b"\x04HTTPS://A.EXAMPLE:8443",
        b"\x00https://a.example./",
        b"\x03https://[0:0::1]/\thttps://b.example/",
        b"\x06/",
    ];
    let mut rng = SplitMix64(SEED);
    let mut inputs = 0;
    for _ in 0..iterations(100_000) {
        let mut input = vec![rng.next() as u8, rng.next() as u8, rng.next() as u8];
        for _ in 0..=rng.below(6) {
            let line = LINES[rng.below(LINES.len() as u64) as usize];
            if rng.below(2) == 0 {
                input.extend_from_slice(line);
            } else {
                input.extend(mutate(&mut rng, line, 1));
            }
            input.push(b'\n');
        }
        let run = std::panic::catch_unwind(|| hostile_shared_redirect::redirect(&input));
        assert!(run.is_ok(), "seed={SEED:#x} input={input:?}");
        inputs += 1;
    }
    assert!(inputs > 0);
}
