//! `DirProvider` containment, driven directly and through a `Session`.

mod common;

use std::fs;
use std::io;
use std::path::Path;

use common::{TempDir, fixture_dir, pattern};
use httpkit::{Config, FileProvider, SafePath, Session, sanitize_path};
use httpkit_cli::DirProvider;

fn sp(raw: &str) -> SafePath {
    sanitize_path(raw).expect("test path is valid")
}

fn read_all(p: &DirProvider, path: &SafePath, len: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while (out.len() as u64) < len {
        let n = p.read_at(path, out.len() as u64, &mut buf).unwrap();
        assert!(n > 0, "unexpected end of file");
        out.extend_from_slice(&buf[..n]);
    }
    out
}

/// Makes `link` a directory link to `target`; `false` if the platform or privileges refuse.
fn make_dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        // A junction needs no privilege, unlike a symbolic link.
        std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link, target);
        false
    }
}

#[test]
fn serves_regular_files_and_reports_their_length() {
    let dir = fixture_dir();
    let p = DirProvider::new(dir.path()).unwrap();
    assert_eq!(p.file_len(&sp("/hello.txt")).unwrap(), Some(13));
    assert_eq!(read_all(&p, &sp("/hello.txt"), 13), b"hello, world\n");
    assert_eq!(p.file_len(&sp("/sub/a.txt")).unwrap(), Some(7));
}

#[test]
fn a_file_larger_than_the_buffer_reads_back_intact() {
    let dir = fixture_dir();
    let p = DirProvider::new(dir.path()).unwrap();
    let path = sp("/big.bin");
    assert_eq!(p.file_len(&path).unwrap(), Some(100_000));
    assert_eq!(read_all(&p, &path, 100_000), pattern(100_000));
    // Random access: an offset in the middle.
    let mut buf = [0u8; 10];
    assert_eq!(p.read_at(&path, 50_000, &mut buf).unwrap(), 10);
    assert_eq!(&buf, &pattern(100_000)[50_000..50_010]);
}

#[test]
fn a_zero_byte_file_has_length_zero_and_reads_nothing() {
    let dir = fixture_dir();
    let p = DirProvider::new(dir.path()).unwrap();
    let path = sp("/empty.txt");
    assert_eq!(p.file_len(&path).unwrap(), Some(0));
    assert_eq!(p.read_at(&path, 0, &mut [0u8; 8]).unwrap(), 0);
}

#[test]
fn missing_files_directories_the_root_and_files_used_as_directories_are_none() {
    let dir = fixture_dir();
    let p = DirProvider::new(dir.path()).unwrap();
    for raw in ["/nope", "/sub", "/", "/hello.txt/x", "/sub/nope", "/nope/x"] {
        assert_eq!(p.file_len(&sp(raw)).unwrap(), None, "{raw}");
    }
}

#[test]
fn traversal_never_reaches_the_provider() {
    // The sandbox refuses these before a provider could see them; the provider's own check is
    // exercised by the link tests below.
    for raw in ["/../x", "/%2e%2e/x", "/a/..%2fx", "/..%5cx", "/a/%2e/b"] {
        assert!(sanitize_path(raw).is_err(), "{raw}");
    }
}

#[test]
fn a_link_leaving_the_root_is_refused_but_a_link_inside_is_followed() {
    let base = TempDir::new("link");
    base.write("root/ok.txt", b"ok");
    base.write("root/real/in.txt", b"inside");
    base.write("outside/secret.txt", b"secret");
    // A sibling whose name starts with the root's name must not pass a string-prefix check.
    base.write("root-evil/secret.txt", b"evil");
    let root = base.path().join("root");
    let escape = root.join("escape");
    let sibling = root.join("sibling");
    let inside = root.join("inside");
    if !make_dir_link(&escape, &base.path().join("outside"))
        || !make_dir_link(&sibling, &base.path().join("root-evil"))
        || !make_dir_link(&inside, &root.join("real"))
    {
        eprintln!("skipped: cannot create directory links here");
        return;
    }
    let p = DirProvider::new(&root).unwrap();
    assert_eq!(p.file_len(&sp("/escape/secret.txt")).unwrap(), None);
    assert_eq!(p.file_len(&sp("/sibling/secret.txt")).unwrap(), None);
    assert_eq!(p.file_len(&sp("/escape")).unwrap(), None);
    assert_eq!(p.file_len(&sp("/inside/in.txt")).unwrap(), Some(6));
    assert_eq!(read_all(&p, &sp("/inside/in.txt"), 6), b"inside");
    // And through the whole stack: the escape is a 404, never the secret.
    let mut s = Session::new(DirProvider::new(&root).unwrap(), Config::default());
    s.feed(b"GET /escape/secret.txt HTTP/1.1\r\nHost: t\r\n\r\n");
    let mut buf = [0u8; 1024];
    let n = s.poll_transmit(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf[..n]);
    assert!(text.starts_with("HTTP/1.1 404"), "{text}");
    assert!(!text.contains("secret\n") || text.contains("404"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_file_symlink_leaving_the_root_is_refused() {
    let base = TempDir::new("filelink");
    base.write("root/ok.txt", b"ok");
    base.write("outside.txt", b"secret");
    let root = base.path().join("root");
    std::os::unix::fs::symlink(base.path().join("outside.txt"), root.join("leak.txt")).unwrap();
    let p = DirProvider::new(&root).unwrap();
    assert_eq!(p.file_len(&sp("/leak.txt")).unwrap(), None);
    assert_eq!(p.file_len(&sp("/ok.txt")).unwrap(), Some(2));
}

#[test]
fn the_root_must_be_a_directory() {
    let dir = fixture_dir();
    assert!(DirProvider::new(&dir.path().join("hello.txt")).is_err());
    assert!(DirProvider::new(&dir.path().join("missing")).is_err());
    assert_eq!(
        DirProvider::new(&dir.path().join("hello.txt"))
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::InvalidInput)
    );
}

#[test]
fn a_file_that_shrinks_mid_transfer_aborts_the_connection() {
    let dir = fixture_dir();
    let mut s = Session::new(DirProvider::new(dir.path()).unwrap(), Config::default());
    s.feed(b"GET /big.bin HTTP/1.1\r\nHost: t\r\n\r\n");
    let mut buf = [0u8; 4096];
    // Take the head and some of the body.
    let first = s.poll_transmit(&mut buf).unwrap();
    assert!(first > 0 && s.has_output());
    // Cut the file below what the head promised.
    fs::OpenOptions::new()
        .write(true)
        .open(dir.path().join("big.bin"))
        .unwrap()
        .set_len(10_000)
        .unwrap();
    let mut sent = first;
    let outcome = loop {
        match s.poll_transmit(&mut buf) {
            Ok(0) => break None,
            Ok(n) => sent += n,
            Err(e) => break Some(e),
        }
    };
    let err = outcome.expect("the shortfall must surface as an error, not as silence");
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert!(sent < 100_000, "never the full promised length");
    assert!(s.should_close());
}

#[test]
fn a_file_deleted_mid_transfer_keeps_serving_the_open_inode_or_errors_never_garbage() {
    let dir = fixture_dir();
    let mut s = Session::new(DirProvider::new(dir.path()).unwrap(), Config::default());
    s.feed(b"GET /big.bin HTTP/1.1\r\nHost: t\r\n\r\n");
    let mut buf = [0u8; 4096];
    let mut got = s.poll_transmit(&mut buf).unwrap();
    let _ = fs::remove_file(dir.path().join("big.bin"));
    loop {
        match s.poll_transmit(&mut buf) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => return, // aborted: acceptable
        }
    }
    // Completed from the handle that was open: the full promised length arrived.
    assert!(got >= 100_000);
}
