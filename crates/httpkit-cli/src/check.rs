//! `httpkit check`: feed a raw request to a fresh session over a small in-memory store and report
//! what the library would answer. Nothing is sent anywhere.

use std::io::{self, Write};

use httpkit::{Config, MemoryFiles, Session};

use crate::tap::{self, Tap};

/// The most input `check` reads, in bytes.
pub const MAX_INPUT: usize = 1024 * 1024;

/// The in-memory store the request is answered from: `/hello.txt` (13 bytes), `/empty.txt`
/// (0 bytes) and `/boot/data.bin` (1000 bytes, byte `i` is `i % 251`).
#[must_use]
pub fn fixture() -> MemoryFiles {
    let mut files = MemoryFiles::new();
    files.insert("/hello.txt", b"hello, world\n".to_vec());
    files.insert("/empty.txt", Vec::new());
    files.insert(
        "/boot/data.bin",
        (0..1000u32).map(|i| (i % 251) as u8).collect(),
    );
    files
}

/// Feeds `input` to a fresh session and writes the verdict to `out`: for every response the
/// status line and the connection decision, and with `show_head` the whole response head.
/// Returns whether the first response was a 2xx (`false` when there was no response at all).
///
/// # Errors
///
/// Writing to `out` failed.
pub fn check_request(input: &[u8], show_head: bool, out: &mut dyn Write) -> io::Result<bool> {
    let mut session = Session::new(fixture(), Config::default());
    let mut tap = Tap::new();
    let mut buf = vec![0u8; 16 * 1024];
    let mut responses = Vec::new();
    let mut sink = |_: &[u8]| -> io::Result<()> { Ok(()) };
    for chunk in input.chunks(4096) {
        match tap::feed_all(&mut session, chunk, &mut buf, &mut tap, &mut sink) {
            Ok(done) => responses.extend(done),
            Err(e) => {
                writeln!(out, "response aborted: {:?}", e.kind())?;
                return Ok(false);
            }
        }
        if session.should_close() {
            break;
        }
    }
    if responses.is_empty() {
        writeln!(
            out,
            "no response: the request head is incomplete, a server would keep waiting"
        )?;
        return Ok(false);
    }
    for (i, r) in responses.iter().enumerate() {
        if i > 0 {
            writeln!(out)?;
        }
        let text = String::from_utf8_lossy(&r.head);
        let status_line = text.lines().next().unwrap_or("");
        writeln!(out, "status: {status_line}")?;
        let close = tap::has_connection_close(&r.head);
        writeln!(
            out,
            "connection: {}",
            if close { "close" } else { "keep-alive" }
        )?;
        if show_head {
            writeln!(out, "head:")?;
            for line in text.lines().filter(|l| !l.is_empty()) {
                writeln!(out, "  {line}")?;
            }
        }
    }
    Ok((200..300).contains(&responses[0].status))
}
