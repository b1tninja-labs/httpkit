//! Observes the bytes that go into and come out of a [`Session`], so the CLI can log and report
//! without the library exposing anything. It pairs each response head with the request line that
//! caused it (responses are strictly in order) and skips response bodies by `Content-Length`.
//! It never records headers other than for the response head the caller asked to see.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io;

use httpkit::{FileProvider, Session};

/// More input than this without a head terminator and the tap gives up on naming requests.
const MAX_PENDING_HEAD: usize = 32 * 1024;

/// One response head seen on the output side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The request method, or `-` if it could not be seen (a refused or incomplete head).
    pub method: String,
    /// The request target as received, or `-`.
    pub target: String,
    /// The status code.
    pub status: u16,
    /// The raw response head, status line through the empty line.
    pub head: Vec<u8>,
}

enum OutState {
    Head,
    Body(u64),
}

/// See the module documentation.
pub struct Tap {
    inbuf: Vec<u8>,
    gave_up: bool,
    pending: VecDeque<(String, String)>,
    state: OutState,
    head: Vec<u8>,
}

impl Tap {
    pub fn new() -> Self {
        Self {
            inbuf: Vec::new(),
            gave_up: false,
            pending: VecDeque::new(),
            state: OutState::Head,
            head: Vec::new(),
        }
    }

    /// Records bytes the session accepted.
    pub fn on_input(&mut self, data: &[u8]) {
        if self.gave_up {
            return;
        }
        self.inbuf.extend_from_slice(data);
        while let Some(pos) = self.inbuf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head: Vec<u8> = self.inbuf.drain(..pos + 4).collect();
            let line = head.strip_prefix(b"\r\n").unwrap_or(&head);
            let line = line.split(|b| *b == b'\r').next().unwrap_or(&[]);
            let mut parts = line.split(|b| *b == b' ');
            let method = parts.next().map_or_else(|| "-".to_owned(), escape_short);
            let target = parts.next().map_or_else(|| "-".to_owned(), escape_target);
            self.pending.push_back((method, target));
        }
        if self.inbuf.len() > MAX_PENDING_HEAD {
            self.gave_up = true;
            self.inbuf = Vec::new();
        }
    }

    /// Records bytes the session produced; returns the response heads that completed.
    pub fn on_output(&mut self, mut data: &[u8]) -> Vec<Response> {
        let mut done = Vec::new();
        while !data.is_empty() {
            match self.state {
                OutState::Body(left) => {
                    let skip = usize::try_from(left).unwrap_or(usize::MAX).min(data.len());
                    data = &data[skip..];
                    let left = left - skip as u64;
                    self.state = if left == 0 {
                        OutState::Head
                    } else {
                        OutState::Body(left)
                    };
                }
                OutState::Head => {
                    let b = data[0];
                    data = &data[1..];
                    self.head.push(b);
                    if self.head.ends_with(b"\r\n\r\n") {
                        let head = std::mem::take(&mut self.head);
                        let (method, target) = self
                            .pending
                            .pop_front()
                            .unwrap_or_else(|| ("-".to_owned(), "-".to_owned()));
                        let body = if method == "HEAD" {
                            0
                        } else {
                            content_length(&head)
                        };
                        if body > 0 {
                            self.state = OutState::Body(body);
                        }
                        done.push(Response {
                            method,
                            target,
                            status: status_code(&head),
                            head,
                        });
                    }
                }
            }
        }
        done
    }
}

fn status_code(head: &[u8]) -> u16 {
    head.get(9..12)
        .and_then(|d| std::str::from_utf8(d).ok())
        .and_then(|d| d.parse().ok())
        .unwrap_or(0)
}

fn content_length(head: &[u8]) -> u64 {
    for line in head.split(|b| *b == b'\n') {
        let Some(colon) = line.iter().position(|b| *b == b':') else {
            continue;
        };
        if line[..colon].eq_ignore_ascii_case(b"content-length") {
            return std::str::from_utf8(&line[colon + 1..])
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

/// Whether the response head carries `Connection: close`.
pub fn has_connection_close(head: &[u8]) -> bool {
    head.split(|b| *b == b'\n').any(|line| {
        let Some(colon) = line.iter().position(|b| *b == b':') else {
            return false;
        };
        line[..colon].eq_ignore_ascii_case(b"connection")
            && String::from_utf8_lossy(&line[colon + 1..])
                .to_ascii_lowercase()
                .contains("close")
    })
}

const MAX_LOGGED: usize = 120;

/// Percent-escapes everything but printable ASCII (and `%` itself), truncated for the log.
pub fn escape_target(raw: &[u8]) -> String {
    let mut s = String::new();
    for &b in raw {
        if s.len() >= MAX_LOGGED {
            s.push_str("...");
            break;
        }
        if (0x21..=0x7e).contains(&b) && b != b'%' {
            s.push(char::from(b));
        } else {
            let _ = write!(s, "%{b:02X}");
        }
    }
    s
}

fn escape_short(raw: &[u8]) -> String {
    let s = escape_target(&raw[..raw.len().min(16)]);
    if s.is_empty() { "-".to_owned() } else { s }
}

/// Moves everything the session has pending through `sink`, telling the tap about it. Returns
/// the response heads that completed. An `Err` is a provider failure (drop the connection) or a
/// failure of `sink`.
///
/// # Errors
///
/// From `poll_transmit` or `sink`.
pub fn drain<P: FileProvider>(
    session: &mut Session<P>,
    buf: &mut [u8],
    tap: &mut Tap,
    sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<Vec<Response>> {
    let mut done = Vec::new();
    while session.has_output() {
        let n = session.poll_transmit(buf)?;
        if n == 0 {
            break;
        }
        done.extend(tap.on_output(&buf[..n]));
        sink(&buf[..n])?;
    }
    Ok(done)
}

/// Feeds `data` to the session, draining output whenever it asks for it.
///
/// # Errors
///
/// From [`drain`].
pub fn feed_all<P: FileProvider>(
    session: &mut Session<P>,
    mut data: &[u8],
    buf: &mut [u8],
    tap: &mut Tap,
    sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<Vec<Response>> {
    let mut done = Vec::new();
    while !data.is_empty() {
        let taken = session.feed(data);
        tap.on_input(&data[..taken]);
        data = &data[taken..];
        let before = done.len();
        done.extend(drain(session, buf, tap, sink)?);
        if taken == 0 && done.len() == before {
            break;
        }
    }
    Ok(done)
}
