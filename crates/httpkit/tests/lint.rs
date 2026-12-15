//! `hostile.noio`: the crate's sources name no socket, file, clock, thread, environment or
//! process API and no `unsafe`. The sources are lexed first, so comments, doc text and string
//! literals cannot cause a match, and `use std::{io, fs}` cannot hide one.
//!
//! `hostile.panic`: clippy denies the panicking constructs it has lints for, by the list at the top
//! of `src/lib.rs`. These tests hold that list and every exception to it in place, and refuse the
//! panicking macros and slice methods that clippy has no lint for.
#![allow(missing_docs)]

mod hostile_shared_lex;

use std::path::{Path, PathBuf};

use hostile_shared_lex::{Token, lex};

/// The modules of `std` the row names, plus the ones that reach the same things by another door:
/// `os` (raw sockets and files), `process` (environment and processes) and `path` (`Path` has
/// file-system methods).
const FORBIDDEN_STD: &[&str] = &[
    "net", "fs", "time", "thread", "env", "os", "process", "path",
];

/// Names that draw on a randomness source, wherever they are imported from.
const FORBIDDEN_IDENTS: &[&str] = &[
    "unsafe",
    "RandomState",
    "DefaultHasher",
    "getrandom",
    "SystemTime",
    "Instant",
];

fn punct(token: Option<&Token>, mark: &str) -> bool {
    matches!(token, Some(Token::Punct(found)) if found == mark)
}

/// Reads the use-tree or path that follows `std` at `tokens[start]`, pushing each second segment
/// (and `*` for a glob or `as` for an alias of `std` itself) onto `found`.
fn after_std(tokens: &[Token], start: usize, found: &mut Vec<String>) {
    if matches!(tokens.get(start), Some(Token::Ident(word)) if word == "as") {
        found.push("as".to_owned());
        return;
    }
    if !punct(tokens.get(start), "::") {
        return;
    }
    match tokens.get(start + 1) {
        Some(Token::Ident(word)) => found.push(word.clone()),
        Some(Token::Punct(mark)) if mark == "*" => found.push("*".to_owned()),
        Some(Token::Punct(mark)) if mark == "{" => in_group(tokens, start + 2, found),
        _ => {}
    }
}

/// The items of a `std::{...}` group that begins at `tokens[start]`.
fn in_group(tokens: &[Token], start: usize, found: &mut Vec<String>) {
    let mut depth = 1;
    let mut item_start = true;
    for (at, token) in tokens.iter().enumerate().skip(start) {
        match token {
            Token::Punct(mark) if mark == "{" => depth += 1,
            Token::Punct(mark) if mark == "}" => depth -= 1,
            Token::Punct(mark) if mark == "," && depth == 1 => {
                item_start = true;
                continue;
            }
            Token::Punct(mark) if mark == "*" && item_start => found.push("*".to_owned()),
            Token::Ident(word) if item_start && word == "self" => {
                if matches!(tokens.get(at + 1), Some(Token::Ident(next)) if next == "as") {
                    found.push("as".to_owned());
                }
            }
            Token::Ident(word) if item_start => found.push(word.clone()),
            _ => {}
        }
        if depth == 0 {
            return;
        }
        item_start = false;
    }
}

/// Every violation in one source file.
fn violations(_file: &str, source: &str) -> Vec<String> {
    let tokens = lex(source);
    let mut out = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let Token::Ident(word) = token else { continue };
        if FORBIDDEN_IDENTS.contains(&word.as_str()) {
            out.push(word.clone());
        }
        // `HashMap` and `HashSet` seed their default hasher from the operating system.
        if matches!(word.as_str(), "HashMap" | "HashSet") {
            out.push(word.clone());
        }
        if word == "std" {
            let mut segments = Vec::new();
            after_std(&tokens, at + 1, &mut segments);
            for segment in segments {
                if FORBIDDEN_STD.contains(&segment.as_str()) || segment == "*" || segment == "as" {
                    out.push(format!("std::{segment}"));
                }
            }
        }
    }
    out
}

fn sources(dir: &Path, into: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("src is readable") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|e| e == "rs") {
            into.push(path);
        }
    }
}

#[test]
fn hostile_noio_the_sources_name_no_io_clock_thread_environment_or_unsafe() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.len() >= 10, "found only {files:?}");
    let mut bad = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy();
        let text = std::fs::read_to_string(path).expect("source is UTF-8");
        for v in violations(&name, &text) {
            bad.push(format!("{}: {v}", path.display()));
        }
    }
    assert!(bad.is_empty(), "forbidden in src/: {bad:#?}");
}

/// A dependency or a build script could do the input and output on the crate's behalf.
#[test]
fn hostile_noio_the_crate_has_no_dependency_and_no_build_script() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).expect("manifest");
    for line in manifest.lines().map(str::trim) {
        let dependency = line.starts_with('[')
            && line.contains("dependencies")
            && !line.contains("dev-dependencies");
        let build = line.starts_with("build ") || line.starts_with("build=");
        assert!(!dependency && !build, "{line}");
    }
    assert!(!root.join("build.rs").exists());
}

#[test]
fn the_scanner_finds_each_pattern_however_it_is_spelled() {
    let planted = [
        "use std::net::TcpStream;",
        "use std::fs;",
        "fn f() { std::fs::read(\"a\"); }",
        "use std::time::Duration;",
        "fn f() { let _ = ::std::thread::current(); }",
        "use std::env;",
        "fn f() { unsafe { } }",
        "unsafe fn f() {}",
        "use std::{io, net::TcpStream};",
        "use std::{io::{self, Read}, fs};",
        "use std::{\n    thread,\n};",
        "use std :: env :: var;",
        "use std::*;",
        "use std::{self as s};",
        "extern crate std as s;",
        "use std::os::windows::io::RawSocket;",
        "use std::collections::hash_map::RandomState;",
        "use std::process::Command;",
        "use std::path::Path;",
    ];
    for code in planted {
        assert!(!violations("x.rs", code).is_empty(), "missed: {code}");
    }
}

#[test]
fn the_scanner_ignores_comments_strings_and_look_alikes() {
    let clean = [
        "// use std::net::TcpStream; unsafe",
        "/// Never reads std::time or std::env.",
        "//! `unsafe` std::fs",
        "/* std::thread /* nested unsafe */ std::fs */ fn f() {}",
        "const A: &str = \"std::fs unsafe\";",
        "const B: &str = r#\"std::net \" unsafe\"#;",
        "const C: &[u8] = b\"std::env unsafe\";",
        "const D: char = '\"'; // std::fs",
        "#![forbid(unsafe_code)]",
        "use std::{fmt, io};",
        "use std::io::Read;",
        "use core::net::Ipv4Addr;",
        "fn thread() {} fn f(env: u8) { thread(); let _ = env; }",
    ];
    for code in clean {
        assert_eq!(
            violations("x.rs", code),
            Vec::<String>::new(),
            "false hit: {code}"
        );
    }
    assert_eq!(
        violations("session.rs", "use std::collections::HashSet;"),
        ["HashSet"]
    );
}

/// The lints `src/lib.rs` must deny outside tests.
const PANIC_LINTS: &[&str] = &[
    "arithmetic_side_effects",
    "expect_used",
    "indexing_slicing",
    "panic",
    "string_slice",
    "todo",
    "unimplemented",
    "unreachable",
    "unwrap_used",
];

/// Every place a source file may allow one of them: the calendar arithmetic of `date.rs`, whose
/// invariants its comments name and its unit tests break.
const ALLOWED: &[(&str, &str)] = &[
    ("date.rs", "arithmetic_side_effects"),
    ("date.rs", "arithmetic_side_effects"),
];

/// Macros and methods that can panic and that clippy, as configured, lets through.
const PANICKING: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "clone_from_slice",
    "copy_from_slice",
    "drain",
    "insert",
    "remove",
    "split_at",
    "split_at_mut",
    "split_off",
    "swap_remove",
    "step_by",
    "extend_from_within",
    "rotate_left",
    "rotate_right",
    "borrow_mut",
];

/// Where one of [`PANICKING`] is used and cannot panic: `octets` bounds what it gives `drain` and
/// `copy_from_slice`, and the `insert` of `provider.rs` is a map's.
const PANICKING_ALLOWED: &[(&str, &str)] = &[
    ("octets.rs", "copy_from_slice"),
    ("octets.rs", "drain"),
    ("provider.rs", "insert"),
];

/// The tokens of a source file without its `#[cfg(test)]` modules.
fn library_tokens(source: &str) -> Vec<Token> {
    let tokens = lex(source);
    let gate = lex("#[cfg(test)]");
    let mut out = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        if tokens[at..].starts_with(&gate) {
            let open = (at..tokens.len())
                .find(|&i| punct(tokens.get(i), "{"))
                .expect("a gated module");
            let mut depth = 0;
            at = open;
            loop {
                if punct(tokens.get(at), "{") {
                    depth += 1;
                } else if punct(tokens.get(at), "}") {
                    depth -= 1;
                }
                at += 1;
                if depth == 0 {
                    break;
                }
            }
        } else {
            out.push(tokens[at].clone());
            at += 1;
        }
    }
    out
}

/// The panic lints a file names, and the panicking words in it.
fn panic_words(source: &str) -> (Vec<String>, Vec<String>) {
    let tokens = library_tokens(source);
    let (mut lints, mut words) = (Vec::new(), Vec::new());
    for (at, token) in tokens.iter().enumerate() {
        let Token::Ident(word) = token else { continue };
        let of_clippy = at >= 2
            && tokens[at - 2] == Token::Ident("clippy".to_owned())
            && punct(tokens.get(at - 1), "::");
        if of_clippy {
            // A group is as good as the lint.
            let group = ["all", "pedantic", "restriction"].contains(&word.as_str());
            if PANIC_LINTS.contains(&word.as_str()) || group {
                lints.push(word.clone());
            }
        } else if PANICKING.contains(&word.as_str()) {
            // A macro is followed by `!`, a method called; a field of the same name is neither.
            let macro_use = punct(tokens.get(at + 1), "!");
            let call = punct(tokens.get(at + 1), "(")
                && at >= 1
                && (punct(tokens.get(at - 1), ".") || punct(tokens.get(at - 1), "::"));
            if macro_use || call {
                words.push(word.clone());
            }
        }
    }
    (lints, words)
}

#[test]
fn hostile_panic_the_lints_are_denied_and_no_other_exception_exists() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let root = std::fs::read_to_string(src.join("lib.rs")).expect("lib.rs");
    let attribute = format!(
        "#![cfg_attr(not(test), deny({}))]",
        PANIC_LINTS
            .iter()
            .map(|l| format!("clippy::{l}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    // rustfmt leaves no comma after the last one inside `deny`, but puts one in the source.
    let mut found = lex(&root);
    let commas: Vec<usize> = (0..found.len().saturating_sub(1))
        .filter(|&i| punct(found.get(i), ",") && punct(found.get(i + 1), ")"))
        .collect();
    for i in commas.into_iter().rev() {
        found.remove(i);
    }
    let wanted = lex(&attribute);
    assert!(
        found.windows(wanted.len()).any(|w| w == wanted),
        "src/lib.rs no longer denies: {attribute}"
    );

    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut allowed = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "lib.rs" {
            continue;
        }
        let text = std::fs::read_to_string(path).expect("source is UTF-8");
        allowed.extend(panic_words(&text).0.into_iter().map(|l| (name.clone(), l)));
    }
    let wanted: Vec<(String, String)> = ALLOWED
        .iter()
        .map(|&(f, l)| (f.to_owned(), l.to_owned()))
        .collect();
    assert_eq!(allowed, wanted);
}

#[test]
fn hostile_panic_the_sources_use_no_panicking_macro_or_slice_method() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let mut bad = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(path).expect("source is UTF-8");
        for word in panic_words(&text).1 {
            if !PANICKING_ALLOWED.contains(&(name.as_str(), word.as_str())) {
                bad.push(format!("{name}: {word}"));
            }
        }
    }
    assert!(bad.is_empty(), "can panic: {bad:#?}");
}

#[test]
fn hostile_panic_the_scanner_skips_tests_and_comments_only() {
    let code = "// assert!(x)\nfn f(v: &mut Vec<u8>) { v.drain(..9); assert!(true); let _ = t.drain; }\n\
                #[cfg(test)]\nmod tests { fn g() { assert_eq!(1, 1); } }\n\
                #[allow(clippy::indexing_slicing)]\nfn h() { let _ = \"split_at\"; }";
    let (lints, words) = panic_words(code);
    assert_eq!(lints, ["indexing_slicing"]);
    assert_eq!(words, ["drain", "assert"]);
}
