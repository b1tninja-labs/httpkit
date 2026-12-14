//! `target.dots`, `target.alias` and `target.profile`.
mod rows_common;

use httpkit::{Alias, PathError, PathProfile, sanitize_path, sanitize_path_with};
use rows_common::{Untouchable, get, run_with, split_head};

const PROFILES: [PathProfile; 3] = [
    PathProfile::Portable,
    PathProfile::Posix,
    PathProfile::Windows,
];

/// `remove_dot_segments` of RFC 3986 section 5.2.4, steps A to E, as the test oracle.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_owned();
    let mut output = String::new();
    while !input.is_empty() {
        if let Some(rest) = input
            .strip_prefix("../")
            .or_else(|| input.strip_prefix("./"))
        {
            input = rest.to_owned();
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            "/".clone_into(&mut input);
        } else if input.starts_with("/../") || input == "/.." {
            let n = if input == "/.." { 3 } else { 4 };
            input.replace_range(..n, "/");
            output.truncate(output.rfind('/').unwrap_or(0));
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let skip = usize::from(input.starts_with('/'));
            let end = input[skip..].find('/').map_or(input.len(), |i| i + skip);
            output.push_str(&input[..end]);
            input.drain(..end);
        }
    }
    output
}

#[test]
fn target_dots_oracle_reproduces_the_rfc_examples() {
    assert_eq!(remove_dot_segments("/a/b/c/./../../g"), "/a/g");
    assert_eq!(remove_dot_segments("mid/content=5/../6"), "mid/6");
}

/// One decoding of the only escape the generated paths hold.
fn decode_dots(path: &str) -> String {
    path.replace("%2e", ".").replace("%2E", ".")
}

/// Every path of one to four segments from the raw and encoded dot forms and their neighbours.
fn dot_paths() -> Vec<String> {
    const SEGMENTS: [&str; 11] = [
        "a", ".", "..", "%2e", "%2E", "%2e%2E", ".%2e", "%2E.", ".a", "a.b", "..a",
    ];
    let mut all: Vec<String> = vec![String::new()];
    let mut out = Vec::new();
    for _ in 0..4 {
        all = all
            .iter()
            .flat_map(|p| SEGMENTS.iter().map(move |s| format!("{p}/{s}")))
            .collect();
        out.extend(all.iter().cloned());
    }
    out
}

#[test]
fn target_dots_a_path_the_algorithm_would_change_is_refused_under_every_profile() {
    let paths = dot_paths();
    assert!(paths.len() > 16_000);
    let mut changed = 0;
    for raw in &paths {
        let decoded = decode_dots(raw);
        let would_change =
            remove_dot_segments(raw) != *raw || remove_dot_segments(&decoded) != decoded;
        for profile in PROFILES {
            let got = sanitize_path_with(raw, profile);
            if would_change {
                assert_eq!(got, Err(PathError::Traversal), "{raw} {profile:?}");
            } else {
                // Unchanged by the algorithm: served as written, never rewritten.
                let p = got.unwrap_or_else(|e| panic!("{raw} {profile:?}: {e}"));
                assert_eq!(p.to_url_path(), decoded, "{raw} {profile:?}");
            }
        }
        changed += usize::from(would_change);
    }
    assert!(changed > 10_000 && changed < paths.len());
}

#[test]
fn target_dots_the_session_answers_400_and_never_looks_the_file_up() {
    for target in [
        "/.",
        "/..",
        "/a/../b",
        "/a/./b",
        "/%2e",
        "/%2E%2e/a",
        "/a/.%2e",
        "/a/%2e.?q=1",
        "http://h/a/../b",
        "http://h/%2e%2e",
    ] {
        let (out, closed) = run_with(
            Untouchable,
            httpkit::Config::default(),
            httpkit::BodyPolicy::Refuse,
            &get(target, ""),
        );
        let (head, _) = split_head(&out);
        assert!(head.starts_with("HTTP/1.1 400 "), "{target}: {head}");
        assert!(!head.contains("Location:"), "{target}");
        assert!(closed, "{target}");
    }
}

/// A spelling that relies on each kind of alias.
fn spellings(alias: Alias) -> &'static [&'static str] {
    match alias {
        // Accepted or refused, both spellings of a pair are one file only on some volumes.
        Alias::CaseCollision => &["/Secret.txt", "/SECRET.TXT", "/secret.txt"],
        // Decomposed (e, combining acute) and composed, raw and encoded.
        Alias::UnicodeRecomposition => &["/e\u{301}", "/\u{e9}", "/e%cc%81", "/%c3%a9"],
        Alias::ShortName => &["/LONGNA~1.TXT", "/PROGRA~1"],
        Alias::DataStream => &["/a.txt:hidden", "/a.txt::$DATA", "/a%3ab"],
        _ => &[],
    }
}

#[test]
fn target_alias_each_profile_refuses_exactly_what_it_says_it_defends() {
    for profile in PROFILES {
        for alias in [
            Alias::CaseCollision,
            Alias::UnicodeRecomposition,
            Alias::ShortName,
            Alias::DataStream,
        ] {
            for raw in spellings(alias) {
                let got = sanitize_path_with(raw, profile);
                assert_eq!(
                    got.is_err(),
                    profile.defends(alias),
                    "{profile:?} {alias:?} {raw:?} {got:?}"
                );
            }
        }
    }
}

#[test]
fn target_alias_the_table_of_which_profile_defends_which() {
    use Alias::{CaseCollision, DataStream, ShortName, UnicodeRecomposition};
    for (alias, portable, windows, posix) in [
        (UnicodeRecomposition, true, true, true),
        (DataStream, true, true, false),
        (CaseCollision, false, false, false),
        (ShortName, false, false, false),
    ] {
        assert_eq!(PathProfile::Portable.defends(alias), portable, "{alias:?}");
        assert_eq!(PathProfile::Windows.defends(alias), windows, "{alias:?}");
        assert_eq!(PathProfile::Posix.defends(alias), posix, "{alias:?}");
    }
}

#[test]
fn target_profile_portable_is_the_default_and_covers_windows() {
    assert_eq!(PathProfile::default(), PathProfile::Portable);
    let pieces = [
        "a", ".", "..", "...", " ", "CON", "nul", "COM1", ":", "\\", "%5c", "*", "?", "<", "%0a",
        "%2f", "%00", "%25", "%", "%c3%a9", "~1",
    ];
    for a in pieces {
        for b in pieces {
            for raw in [format!("/{a}{b}"), format!("/{a}/{b}")] {
                let portable = sanitize_path_with(&raw, PathProfile::Portable);
                assert_eq!(portable, sanitize_path(&raw), "{raw:?}");
                if let Err(e) = sanitize_path_with(&raw, PathProfile::Windows) {
                    assert_eq!(portable, Err(e), "{raw:?}");
                }
            }
        }
    }
}

#[test]
fn target_profile_posix_accepts_what_only_windows_would_refuse() {
    for (raw, segment, windows) in [
        ("/a\\b", "a\\b", PathError::Backslash),
        ("/a%5Cb", "a\\b", PathError::EncodedBackslash),
        ("/a:b", "a:b", PathError::Colon),
        ("/a%2ab", "a*b", PathError::ForbiddenChar),
        ("/a%3cb", "a<b", PathError::ForbiddenChar),
        ("/a%3eb", "a>b", PathError::ForbiddenChar),
        ("/a%22b", "a\"b", PathError::ForbiddenChar),
        ("/a%7cb", "a|b", PathError::ForbiddenChar),
        ("/a%3fb", "a?b", PathError::ForbiddenChar),
        ("/a%01b", "a\u{1}b", PathError::Control),
        ("/a%7fb", "a\u{7f}b", PathError::Control),
        ("/a.", "a.", PathError::TrailingDotOrSpace),
        ("/a%20", "a ", PathError::TrailingDotOrSpace),
        ("/%20a", " a", PathError::TrailingDotOrSpace),
        ("/...", "...", PathError::Traversal),
        ("/CON", "CON", PathError::ReservedName),
        ("/com1.txt", "com1.txt", PathError::ReservedName),
    ] {
        let p =
            sanitize_path_with(raw, PathProfile::Posix).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(p.segments(), [segment], "{raw}");
        assert_eq!(
            sanitize_path_with(raw, PathProfile::Windows),
            Err(windows),
            "{raw}"
        );
    }
}

#[test]
fn target_profile_posix_still_refuses_nul_and_slash_tricks() {
    for (raw, want) in [
        ("a", PathError::NotAbsolute),
        ("//a", PathError::EmptySegment),
        ("/a/", PathError::EmptySegment),
        ("/%2f", PathError::EncodedSlash),
        ("/a%2Fb", PathError::EncodedSlash),
        ("/a%00", PathError::Nul),
        ("/a\0", PathError::Nul),
        ("/.", PathError::Traversal),
        ("/a/..", PathError::Traversal),
        ("/%2e%2e", PathError::Traversal),
        ("/%252e", PathError::DoubleEncoding),
        ("/a%z1", PathError::BadEscape),
        ("/%c3%a9", PathError::NonAscii),
    ] {
        assert_eq!(
            sanitize_path_with(raw, PathProfile::Posix),
            Err(want),
            "{raw:?}"
        );
    }
}
