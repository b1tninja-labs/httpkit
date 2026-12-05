//! The blocking, thread-per-connection server: all sockets, clocks and threads live here.
//!
//! Each connection drives an [`httpkit::Session`] exactly as the library documents: `feed` may
//! take fewer bytes than offered (drain, then feed the rest), `poll_transmit` failing means drop
//! the connection, and `should_close` means shut down.
//!
//! Time is this module's job. Reads wake every few tens of milliseconds to check three limits:
//! the head timeout (measured from the first byte of a request that has not been answered yet),
//! the idle timeout (measured from the end of the last response, or from accept) and the
//! server's stop flag. Expiry closes the connection without a response: the session has no way
//! to inject a 408, and writing one around it could interleave with its output.
//!
//! A pipelined request whose head is only partly buffered when a response finishes is covered by
//! the idle timeout until its next byte arrives and by the head timeout after that, so one
//! such connection can live for at most idle plus head timeout without progress.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

use httpkit::{Config, Session};

use crate::provider::{DirProvider, canonical_root};
use crate::tap::{self, Tap};

/// How the server behaves; the fields mirror the `serve` flags.
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// The directory to serve.
    pub root: PathBuf,
    /// The address to bind; port 0 picks a free one.
    pub listen: SocketAddr,
    /// Most simultaneous connections; one more is closed at once.
    pub max_connections: usize,
    /// Time allowed for a request head to complete after its first byte.
    pub head_timeout: Duration,
    /// Time a connection may be silent between requests, and one blocked write may take.
    pub idle_timeout: Duration,
    /// Stop after this long, if set.
    pub max_runtime: Option<Duration>,
    /// Produce no request log lines.
    pub quiet: bool,
}

impl ServeOptions {
    /// Defaults for `root`: `127.0.0.1:8080`, 64 connections, 10 s head, 30 s idle, no deadline.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            listen: SocketAddr::from(([127, 0, 0, 1], 8080)),
            max_connections: 64,
            head_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(30),
            max_runtime: None,
            quiet: false,
        }
    }
}

/// Asks a running [`Server`] to stop; cheap to clone and usable from any thread.
#[derive(Debug, Clone, Default)]
pub struct StopHandle(Arc<AtomicBool>);

impl StopHandle {
    /// Requests a stop: the accept loop ends and open connections are closed.
    pub fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A bound listener plus its options. Make one with [`Server::bind`], then call [`Server::run`].
pub struct Server {
    listener: TcpListener,
    opts: ServeOptions,
    root: Arc<PathBuf>,
    stop: StopHandle,
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Server {
    /// Validates the root and binds the listening socket.
    ///
    /// # Errors
    ///
    /// The root is not a directory, or the address cannot be bound.
    pub fn bind(opts: ServeOptions) -> io::Result<Self> {
        let root = Arc::new(canonical_root(&opts.root)?);
        let listener = TcpListener::bind(opts.listen)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            opts,
            root,
            stop: StopHandle::default(),
        })
    }

    /// The address actually bound (the real port when port 0 was asked).
    ///
    /// # Errors
    ///
    /// The socket cannot report its address.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// A handle that stops [`Server::run`].
    #[must_use]
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// Accepts connections until stopped or `max_runtime` has passed, then closes the open ones
    /// and returns. Request log lines are written to `log` (nothing if `quiet`).
    ///
    /// # Errors
    ///
    /// Only a failure to write to `log` is reported; accept errors are retried.
    pub fn run(self, log: &mut dyn Write) -> io::Result<()> {
        let started = Instant::now();
        let active = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel::<String>();
        let mut threads: Vec<JoinHandle<()>> = Vec::new();
        let mut result = Ok(());
        let timeouts = Timeouts::new(&self.opts);
        loop {
            while let Ok(line) = rx.try_recv() {
                if result.is_ok() {
                    result = writeln!(log, "{line}");
                }
            }
            if self.stop.stopped()
                || self
                    .opts
                    .max_runtime
                    .is_some_and(|m| started.elapsed() >= m)
            {
                break;
            }
            match self.listener.accept() {
                Ok((stream, peer)) => {
                    if active.load(Ordering::SeqCst) >= self.opts.max_connections {
                        if !self.opts.quiet {
                            let _ = tx.send(format!("{peer} refused: connection cap reached"));
                        }
                        drop(stream);
                        continue;
                    }
                    active.fetch_add(1, Ordering::SeqCst);
                    let guard = ActiveGuard(Arc::clone(&active));
                    let root = Arc::clone(&self.root);
                    let stop = self.stop.clone();
                    let log_tx = (!self.opts.quiet).then(|| tx.clone());
                    threads.retain(|h| !h.is_finished());
                    threads.push(thread::spawn(move || {
                        let _guard = guard;
                        let _ = stream.set_nonblocking(false);
                        serve_connection(stream, peer, root, timeouts, &stop, log_tx.as_ref());
                    }));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
        self.stop.stop();
        for t in threads {
            let _ = t.join();
        }
        drop(tx);
        while let Ok(line) = rx.try_recv() {
            if result.is_ok() {
                result = writeln!(log, "{line}");
            }
        }
        result
    }
}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    head: Duration,
    idle: Duration,
    tick: Duration,
}

impl Timeouts {
    fn new(o: &ServeOptions) -> Self {
        let tick = Duration::from_millis(50)
            .min(o.head_timeout / 2)
            .min(o.idle_timeout / 2)
            .max(Duration::from_millis(1));
        Self {
            head: o.head_timeout,
            idle: o.idle_timeout,
            tick,
        }
    }
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

fn serve_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    root: Arc<PathBuf>,
    t: Timeouts,
    stop: &StopHandle,
    log: Option<&Sender<String>>,
) {
    let say = |msg: String| {
        if let Some(tx) = log {
            let _ = tx.send(msg);
        }
    };
    if stream.set_read_timeout(Some(t.tick)).is_err()
        || stream.set_write_timeout(Some(t.idle)).is_err()
    {
        return;
    }
    let _ = stream.set_nodelay(true);
    let mut session = Session::new(DirProvider::with_root(root), Config::default());
    let mut tap = Tap::new();
    let mut rbuf = [0u8; 8192];
    let mut obuf = vec![0u8; 16 * 1024];
    let mut last_activity = Instant::now();
    let mut head_started: Option<Instant> = None;
    loop {
        if stop.stopped() {
            return;
        }
        match stream.read(&mut rbuf) {
            Ok(0) => return,
            Ok(n) => {
                head_started.get_or_insert_with(Instant::now);
                // The library has no clock; this is where the program supplies one (`Date`, RFC 9110 6.6.1).
                session.set_time(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs()),
                );
                let mut writer = &stream;
                let result =
                    tap::feed_all(&mut session, &rbuf[..n], &mut obuf, &mut tap, &mut |b| {
                        writer.write_all(b)
                    });
                match result {
                    Ok(done) => {
                        if !done.is_empty() {
                            head_started = None;
                            last_activity = Instant::now();
                        }
                        for r in done {
                            say(format!("{peer} {} {} {}", r.method, r.target, r.status));
                        }
                    }
                    Err(e) => {
                        say(format!("{peer} connection dropped: {:?}", e.kind()));
                        return;
                    }
                }
                if session.should_close() {
                    linger_close(&stream);
                    return;
                }
            }
            Err(e) if is_timeout(&e) => {}
            Err(_) => return,
        }
        let now = Instant::now();
        if let Some(h) = head_started {
            if now.duration_since(h) >= t.head {
                say(format!("{peer} closed: head timeout"));
                return;
            }
        } else if now.duration_since(last_activity) >= t.idle {
            say(format!("{peer} closed: idle timeout"));
            return;
        }
    }
}

/// Half-closes, then reads and discards for a short, bounded time, so a client still sending
/// does not turn the close into a reset that destroys the response it has not yet read.
fn linger_close(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut sink = [0u8; 4096];
    let mut reader = stream;
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        match reader.read(&mut sink) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if is_timeout(&e) => break,
            Err(_) => break,
        }
    }
}
