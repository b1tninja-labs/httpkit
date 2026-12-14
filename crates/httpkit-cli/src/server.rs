//! The blocking, thread-per-connection server: all sockets, clocks and threads live here.
//!
//! Each connection drives an [`httpkit::Session`] exactly as the library documents: `feed` may
//! take fewer bytes than offered (drain, then feed the rest), `poll_transmit` failing means drop
//! the connection, and `should_close` means shut down.
//!
//! Time is this module's job, the decisions about it are the library's. Reads wake every few tens
//! of milliseconds to tell the session the time and to check the server's stop flag. A head not
//! complete within the head timeout is answered `408` and closed; a connection silent for the idle
//! timeout is closed without a response. Closing is staged (RFC 9112 section 9.6 paragraph 10): the
//! write side is shut down, then input is read and dropped until the peer closes, or for half a
//! second or the library's byte bound. A blocked write is ended by the socket's write timeout,
//! which is the idle timeout.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

use httpkit::{CloseReason, CloseStage, Config, Session, Timeouts};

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
        let limits = Limits::new(&self.opts);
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
                        serve_connection(stream, peer, root, limits, &stop, log_tx.as_ref());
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

/// How long is read after the half-close.
const DRAIN: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy)]
struct Limits {
    session: Timeouts,
    write: Duration,
    tick: Duration,
}

impl Limits {
    fn new(o: &ServeOptions) -> Self {
        let tick = Duration::from_millis(50)
            .min(o.head_timeout / 2)
            .min(o.idle_timeout / 2)
            .max(Duration::from_millis(1));
        let mut session = Timeouts::default();
        session.head = Some(o.head_timeout);
        session.idle = Some(o.idle_timeout);
        session.drain = Some(DRAIN);
        // The head timeout is the one rule the flags document.
        session.min_head_rate = 0;
        Self {
            session,
            write: o.idle_timeout,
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

/// The log words for a close the session decided on.
fn why(reason: CloseReason) -> &'static str {
    match reason {
        CloseReason::TlsOnPlainPort => "TLS on the plaintext port",
        CloseReason::IdleTimeout => "idle timeout",
        CloseReason::HeadTimeout => "head timeout",
        CloseReason::BodyTimeout => "body timeout",
        CloseReason::WriteStalled => "write stalled",
        CloseReason::IncompleteRequest => "incomplete request",
        _ => "by the session",
    }
}

fn serve_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    root: Arc<PathBuf>,
    l: Limits,
    stop: &StopHandle,
    log: Option<&Sender<String>>,
) {
    let say = |msg: String| {
        if let Some(tx) = log {
            let _ = tx.send(msg);
        }
    };
    if stream.set_read_timeout(Some(l.tick)).is_err()
        || stream.set_write_timeout(Some(l.write)).is_err()
    {
        return;
    }
    let _ = stream.set_nodelay(true);
    let mut session = Session::new(DirProvider::with_root(root), Config::default());
    session.set_timeouts(l.session);
    let mut tap = Tap::new();
    let mut rbuf = [0u8; 8192];
    let mut obuf = vec![0u8; 16 * 1024];
    let epoch = Instant::now();
    let mut half_closed = false;
    let mut told_why = false;
    // Set the library's clock first: it has none, so a wait is counted from when it is told.
    session.on_time(epoch.elapsed());
    while !stop.stopped() {
        session.on_time(epoch.elapsed());
        if !told_why {
            if let Some(reason) = session.close_reason() {
                told_why = true;
                say(format!("{peer} closed: {}", why(reason)));
            }
        }
        // What `on_time` or `peer_closed` queued.
        if session.has_output() {
            let mut writer = &stream;
            let result = tap::drain(&mut session, &mut obuf, &mut tap, &mut |b| {
                writer.write_all(b)
            });
            if !report(result, peer, &say) {
                return;
            }
            continue;
        }
        match session.close_stage() {
            CloseStage::Close => return,
            CloseStage::HalfClose if !half_closed => {
                half_closed = true;
                let _ = stream.shutdown(Shutdown::Write);
            }
            _ => {}
        }
        match stream.read(&mut rbuf) {
            Ok(0) => session.peer_closed(),
            Ok(n) if half_closed => {
                session.feed(&rbuf[..n]);
            }
            Ok(n) => {
                session.on_time(epoch.elapsed());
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
                if !report(result, peer, &say) {
                    return;
                }
            }
            Err(e) if is_timeout(&e) => {}
            Err(_) => return,
        }
    }
}

/// Logs the responses that were written; `false` if the connection has to be dropped.
fn report(result: io::Result<Vec<tap::Response>>, peer: SocketAddr, say: &dyn Fn(String)) -> bool {
    match result {
        Ok(done) => {
            for r in done {
                say(format!("{peer} {} {} {}", r.method, r.target, r.status));
            }
            true
        }
        Err(e) => {
            say(format!("{peer} connection dropped: {:?}", e.kind()));
            false
        }
    }
}
