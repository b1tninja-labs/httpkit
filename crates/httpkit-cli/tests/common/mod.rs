//! Shared helpers: temp directories, a running server, a tiny HTTP client. No fixed ports.
#![allow(dead_code, reason = "each test crate uses a different subset")]

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use httpkit_cli::{ServeOptions, Server, StopHandle};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// How long a client waits for something that should happen. It only ends a failing test, so it is
/// far more than a loaded machine needs, and still less than the server's default idle timeout
/// (30 s), which must not be able to stand in for a close under test.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// A uniquely named directory below the system temp directory, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "httpkit-cli-test-{tag}-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Writes `data` at the relative path `rel` (with `/` separators), creating directories.
    pub fn write(&self, rel: &str, data: &[u8]) {
        let p = self.0.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(p, data).expect("write file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The deterministic content of the large test file.
pub fn pattern(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i * 7 % 251).expect("below 251"))
        .collect()
}

/// A directory with the files the server tests use.
pub fn fixture_dir() -> TempDir {
    let d = TempDir::new("serve");
    d.write("hello.txt", b"hello, world\n");
    d.write("empty.txt", b"");
    d.write("big.bin", &pattern(100_000));
    d.write("sub/a.txt", b"in sub\n");
    d
}

/// A server running on a thread, stopped and joined on drop.
pub struct Running {
    pub addr: SocketAddr,
    stop: StopHandle,
    join: Option<JoinHandle<Vec<u8>>>,
}

pub fn start(root: &Path, tweak: impl FnOnce(&mut ServeOptions)) -> Running {
    let mut opts = ServeOptions::new(root.to_path_buf());
    opts.listen = "127.0.0.1:0".parse().unwrap();
    tweak(&mut opts);
    let server = Server::bind(opts).expect("bind");
    let addr = server.local_addr().expect("addr");
    let stop = server.stop_handle();
    let join = std::thread::spawn(move || {
        let mut log = Vec::new();
        server.run(&mut log).expect("run");
        log
    });
    Running {
        addr,
        stop,
        join: Some(join),
    }
}

impl Running {
    pub fn client(&self) -> Client {
        Client::connect(self.addr)
    }

    /// Stops the server and returns what it logged.
    pub fn finish(mut self) -> String {
        self.stop.stop();
        let log = self
            .join
            .take()
            .expect("joined once")
            .join()
            .expect("server thread");
        String::from_utf8(log).expect("log is UTF-8")
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// A parsed response.
#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub head: String,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    }
}

pub struct Client {
    reader: BufReader<TcpStream>,
}

impl Client {
    pub fn connect(addr: SocketAddr) -> Self {
        let s = TcpStream::connect(addr).expect("connect");
        s.set_read_timeout(Some(PATIENCE)).unwrap();
        Self {
            reader: BufReader::new(s),
        }
    }

    pub fn reader_mut(&mut self) -> &mut BufReader<TcpStream> {
        &mut self.reader
    }

    /// Whether the server has sent anything, or closed, that has not been read. Does not wait.
    pub fn has_input(&mut self) -> bool {
        if !self.reader.buffer().is_empty() {
            return true;
        }
        let s = self.reader.get_ref();
        s.set_nonblocking(true).unwrap();
        let peeked = s.peek(&mut [0]);
        s.set_nonblocking(false).unwrap();
        !matches!(peeked, Err(e) if e.kind() == io::ErrorKind::WouldBlock)
    }

    /// Like `send`, but reports a failed write instead of panicking.
    pub fn try_send(&mut self, bytes: &[u8]) -> bool {
        self.reader.get_mut().write_all(bytes).is_ok()
    }

    pub fn send(&mut self, bytes: &[u8]) {
        self.reader.get_mut().write_all(bytes).expect("send");
    }

    /// Reads one response; `head_only` for the answer to a HEAD request.
    pub fn response(&mut self, head_only: bool) -> Resp {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).expect("read head");
            assert!(n > 0, "connection closed inside a head: {head:?}");
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .expect("status");
        let mut resp = Resp {
            status,
            head,
            body: Vec::new(),
        };
        if !head_only {
            let len: usize = resp
                .header("content-length")
                .expect("content-length")
                .parse()
                .unwrap();
            resp.body = vec![0; len];
            self.reader.read_exact(&mut resp.body).expect("read body");
        }
        resp
    }

    pub fn get(&mut self, target: &str) -> Resp {
        self.send(format!("GET {target} HTTP/1.1\r\nHost: t\r\n\r\n").as_bytes());
        self.response(false)
    }

    /// Asserts the server closes the connection (EOF or reset) within `limit`; returns how long
    /// it took.
    pub fn expect_closed(&mut self, limit: Duration) -> Duration {
        let start = Instant::now();
        self.reader.get_ref().set_read_timeout(Some(limit)).unwrap();
        let mut buf = [0u8; 256];
        match self.reader.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => panic!("expected close, got {n} bytes: {:?}", &buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                panic!("connection still open after {limit:?}")
            }
            Err(_) => {} // reset or aborted: closed
        }
        start.elapsed()
    }
}
