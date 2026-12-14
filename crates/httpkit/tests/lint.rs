//! `hostile.noio`: the crate's sources name no socket, file, clock, thread, environment or
//! process API and no `unsafe`. The sources are lexed first, so comments, doc text and string
//! literals cannot cause a match, and `use std::{io, fs}` cannot hide one.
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

/// `HashMap` and `HashSet` seed their default hasher from the operating system. `MemoryFiles`
/// uses one (`docs/evidence-hostile.md`, `hostile.noio`); no other source may.
const HASH_CONTAINER_EXCEPTION: &str = "provider.rs";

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
fn violations(file: &str, source: &str) -> Vec<String> {
    let tokens = lex(source);
    let mut out = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let Token::Ident(word) = token else { continue };
        if FORBIDDEN_IDENTS.contains(&word.as_str()) {
            out.push(word.clone());
        }
        if matches!(word.as_str(), "HashMap" | "HashSet") && file != HASH_CONTAINER_EXCEPTION {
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
        violations(HASH_CONTAINER_EXCEPTION, "use std::collections::HashMap;"),
        Vec::<String>::new()
    );
    assert_eq!(
        violations("session.rs", "use std::collections::HashSet;"),
        ["HashSet"]
    );
}
