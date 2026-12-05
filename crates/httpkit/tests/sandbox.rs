//! Hostile path sweep for the sandbox.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;

use common::{SplitMix64, iterations};
use httpkit::{PathError, sanitize_path};

#[test]
fn accepted_paths() {
    for (raw, segs) in [
        ("/", &[][..]),
        ("/a", &["a"][..]),
        ("/boot/x64/bootx64.efi", &["boot", "x64", "bootx64.efi"][..]),
        ("/a%20b", &["a b"][..]),
        ("/%62oot", &["boot"][..]),
        ("/a.b.c", &["a.b.c"][..]),
        ("/.hidden", &[".hidden"][..]),
        ("/a..b", &["a..b"][..]),
        ("/a_b-c~d", &["a_b-c~d"][..]),
        ("/CONSOLE.efi", &["CONSOLE.efi"][..]),
        ("/COM10", &["COM10"][..]),
        ("/LPT", &["LPT"][..]),
        ("/a$b", &["a$b"][..]),
    ] {
        let p = sanitize_path(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(p.segments(), segs, "{raw}");
    }
}

#[test]
fn hostile_corpus() {
    use PathError::*;
    let cases: &[(&str, PathError)] = &[
        ("a/b", NotAbsolute),
        ("", NotAbsolute),
        ("//a", EmptySegment),
        ("/a//b", EmptySegment),
        ("/a/", EmptySegment),
        ("/..", Traversal),
        ("/.", Traversal),
        ("/a/../b", Traversal),
        ("/a/./b", Traversal),
        ("/...", Traversal),
        ("/%2e%2e", Traversal),
        ("/%2E%2E/x", Traversal),
        ("/.%2e", Traversal),
        ("/%2e", Traversal),
        ("/a/%2e%2e/%2e%2e/etc/passwd", Traversal),
        ("/a%2fb", EncodedSlash),
        ("/a%2Fb", EncodedSlash),
        ("/%2f", EncodedSlash),
        ("/..%2f..%2fetc", EncodedSlash),
        ("/a%5cb", EncodedBackslash),
        ("/a%5Cb", EncodedBackslash),
        ("/a\\b", Backslash),
        ("/..\\..\\x", Backslash),
        ("/a%00b", Nul),
        ("/a\u{0}b", Nul),
        ("/%252e%252e", DoubleEncoding),
        ("/%252f", DoubleEncoding),
        ("/%25", DoubleEncoding),
        ("/a%", BadEscape),
        ("/a%2", BadEscape),
        ("/a%zz", BadEscape),
        ("/a%g0", BadEscape),
        ("/C:", Colon),
        ("/C:/Windows", Colon),
        ("/c%3a", Colon),
        ("/a/D:x", Colon),
        ("/file:stream", Colon),
        ("/file::$DATA", Colon),
        ("/CON", ReservedName),
        ("/con", ReservedName),
        ("/Con.efi", ReservedName),
        ("/a/NUL", ReservedName),
        ("/nul.txt", ReservedName),
        ("/PRN", ReservedName),
        ("/AUX.x.y", ReservedName),
        ("/COM1", ReservedName),
        ("/com9.efi", ReservedName),
        ("/COM0", ReservedName),
        ("/LPT1", ReservedName),
        ("/lpt5.txt", ReservedName),
        ("/CONIN$", ReservedName),
        ("/CONOUT$", ReservedName),
        ("/CLOCK$", ReservedName),
        ("/%63on", ReservedName),
        ("/CON%20.txt", ReservedName),
        ("/a.", TrailingDotOrSpace),
        ("/a%20", TrailingDotOrSpace),
        ("/%20a", TrailingDotOrSpace),
        ("/a/b./c", TrailingDotOrSpace),
        ("/a%01", Control),
        ("/a%1f", Control),
        ("/a%7f", Control),
        ("/a\tb", Control),
        ("/a%0d%0a", Control),
        ("/a%80", NonAscii),
        ("/caf\u{e9}", NonAscii),
        ("/%c3%a9", NonAscii),
        ("/a%3cb", ForbiddenChar),
        ("/a%3eb", ForbiddenChar),
        ("/a%22b", ForbiddenChar),
        ("/a%7cb", ForbiddenChar),
        ("/a%3fb", ForbiddenChar),
        ("/a%2ab", ForbiddenChar),
        ("/a?b", ForbiddenChar),
        ("/a*", ForbiddenChar),
    ];
    for (raw, want) in cases {
        assert_eq!(sanitize_path(raw), Err(*want), "{raw:?}");
    }
    assert_eq!(
        sanitize_path(&format!("/{}", "a".repeat(2048))),
        Err(TooLong)
    );
    assert_eq!(
        sanitize_path(&format!("/{}", "a".repeat(256))),
        Err(SegmentTooLong)
    );
    assert!(sanitize_path(&format!("/{}", "a".repeat(255))).is_ok());
    let deep = "/a".repeat(33);
    assert_eq!(sanitize_path(&deep), Err(TooManySegments));
    assert!(sanitize_path(&"/a".repeat(32)).is_ok());
}

/// Invariant every accepted path must satisfy, whatever produced it.
fn assert_safe(raw: &str) {
    if let Ok(p) = sanitize_path(raw) {
        for s in p.segments() {
            assert!(!s.is_empty(), "{raw:?}");
            assert!(s.is_ascii(), "{raw:?}");
            assert!(
                !s.contains(['/', '\\', ':', '\0', '%', '<', '>', '"', '|', '?', '*']),
                "{raw:?} -> {s:?}"
            );
            assert!(!s.bytes().any(|b| b < 0x20 || b == 0x7f), "{raw:?}");
            assert!(!s.bytes().all(|b| b == b'.'), "{raw:?}");
            assert!(!s.ends_with(['.', ' ']) && !s.starts_with(' '), "{raw:?}");
            let stem = s.split('.').next().unwrap().to_ascii_uppercase();
            assert!(
                !["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()),
                "{raw:?}"
            );
        }
        assert!(p.to_url_path().starts_with('/'));
    }
}

#[test]
fn exhaustive_short_sweep() {
    // Every string of up to 3 characters over an alphabet of the dangerous pieces.
    let alpha: &[&str] = &[
        "/", ".", "%2e", "%2f", "%5c", "\\", "%00", "%25", ":", "a", " ", "%", "2", "e", "%0a",
        "~", "\u{e9}",
    ];
    let mut n = 0u32;
    for a in alpha {
        for b in alpha {
            for c in alpha {
                for d in alpha {
                    assert_safe(&format!("/{a}{b}{c}{d}"));
                    n += 1;
                }
            }
        }
    }
    assert!(n > 80_000);
}

#[test]
fn seeded_random_sweep() {
    let alpha: &[&str] = &[
        "/", ".", "..", "%2e", "%2E", "%2f", "%2F", "%5c", "%5C", "\\", "%00", "%25", ":", "a",
        "b", " ", "%", "CON", "nul", "COM1", "%20", "%3a", "~", "\u{0}", "\r", "\n", "%0d", "%0a",
        "*", "?", "<", "%252e", "\u{e9}", "%c3", "%a9", "$",
    ];
    let mut rng = SplitMix64(0xC0FF_EE00_1234_5678);
    for _ in 0..iterations(200_000) {
        let n = 1 + rng.below(12);
        let mut s = String::from("/");
        for _ in 0..n {
            s.push_str(alpha[rng.below(alpha.len() as u64) as usize]);
        }
        assert_safe(&s);
    }
}
