//! Time limits and the end of a connection, as data. The core has no clock: the caller passes the
//! time in with [`crate::Session::on_time`], reads the nearest limit with
//! [`crate::Session::next_deadline`] and carries out what [`crate::Session::close_stage`] says.

use core::time::Duration;

/// The limits of one connection in time, and on what is read after the server has stopped writing.
/// Set with [`crate::Session::set_timeouts`]; `None` turns a limit off.
///
/// Times are only enforced on a session that is told the time. A byte of rate is a byte as
/// received, chunk framing included. Start from [`Timeouts::default`] and change fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timeouts {
    /// Silence between requests, and before the first one (default 30 s). Expiry closes without a
    /// response.
    pub idle: Option<Duration>,
    /// From the first byte of a request head to its end (default 10 s). Expiry is `408`.
    pub head: Option<Duration>,
    /// The whole of the request content (default 60 s). Expiry is `408`.
    pub body: Option<Duration>,
    /// Response bytes are waiting and [`crate::Session::poll_transmit`] has handed none out (default
    /// 30 s). Expiry drops the connection. It measures what the caller takes, so take more only
    /// once the last piece has been written.
    pub write_stall: Option<Duration>,
    /// Reading after the half-close, see [`CloseStage::HalfClose`] (default 1 s).
    pub drain: Option<Duration>,
    /// Most bytes read and thrown away after the half-close; one more ends the drain (default
    /// 64 KiB).
    pub drain_bytes: u64,
    /// Fewest bytes per second a head may average once [`Timeouts::rate_grace`] has passed
    /// (default 64; 0 turns the rule off). Too slow is `408`.
    pub min_head_rate: u32,
    /// The same for request content (default 128; 0 turns the rule off).
    pub min_body_rate: u32,
    /// How long a head or content may take before its rate is looked at (default 5 s).
    pub rate_grace: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            idle: Some(Duration::from_secs(30)),
            head: Some(Duration::from_secs(10)),
            body: Some(Duration::from_secs(60)),
            write_stall: Some(Duration::from_secs(30)),
            drain: Some(Duration::from_secs(1)),
            drain_bytes: 64 * 1024,
            min_head_rate: 64,
            min_body_rate: 128,
            rate_grace: Duration::from_secs(5),
        }
    }
}

/// What the connection is waiting for when a [`Deadline`] runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeadlineKind {
    /// A new request.
    Idle,
    /// The rest of a request head.
    Head,
    /// The rest of the request content.
    Body,
    /// The caller to take more of the response.
    WriteStall,
    /// The peer to close after the half-close.
    Drain,
}

/// The nearest limit in time on a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deadline {
    /// What is being waited for.
    pub kind: DeadlineKind,
    /// When it has passed, on the clock of [`crate::Session::on_time`].
    pub at: Duration,
}

/// What the caller has to do with the transport. A server closes in stages so that a reset does not
/// destroy a response the peer has not read yet (RFC 9112 section 9.6 paragraphs 9 and 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloseStage {
    /// Carry on.
    Open,
    /// The connection will close; the last response is still being handed out.
    Flush,
    /// Once everything taken from [`crate::Session::poll_transmit`] has been written, shut down the
    /// write side only. Keep reading into [`crate::Session::feed`], which throws the bytes away, and
    /// report end of stream with [`crate::Session::peer_closed`].
    HalfClose,
    /// Close the transport.
    Close,
}

/// Why the session itself ended a connection. A close that a request or a response asked for, and a
/// request that was refused, have no reason here: the response says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloseReason {
    /// The first octet was that of a TLS handshake record on a plaintext connection. Nothing was
    /// parsed and nothing is sent.
    TlsOnPlainPort,
    /// No request arrived in time.
    IdleTimeout,
    /// A request head did not arrive in time, or too slowly.
    HeadTimeout,
    /// Request content did not arrive in time, or too slowly.
    BodyTimeout,
    /// The response was not taken in time.
    WriteStalled,
    /// The peer closed its side in the middle of a request.
    IncompleteRequest,
}

/// When an average of `rate` bytes per second is no longer met by `bytes` received since `since`.
pub(crate) fn rate_deadline(
    since: Duration,
    grace: Duration,
    bytes: u64,
    rate: u32,
) -> Option<Duration> {
    if rate == 0 {
        return None;
    }
    since
        .checked_add(grace)?
        .checked_add(Duration::from_secs(bytes).checked_div(rate)?)
}

/// The limit in time on waiting for `kind` since `since`, with `bytes` of a head or of content
/// received so far.
pub(crate) fn deadline(
    timeouts: &Timeouts,
    kind: DeadlineKind,
    since: Duration,
    bytes: u64,
) -> Option<Deadline> {
    let t = timeouts;
    let (limit, rate) = match kind {
        DeadlineKind::Idle => (t.idle, 0),
        DeadlineKind::Head => (t.head, t.min_head_rate),
        DeadlineKind::Body => (t.body, t.min_body_rate),
        DeadlineKind::WriteStall => (t.write_stall, 0),
        DeadlineKind::Drain => (t.drain, 0),
    };
    let total = limit.and_then(|d| since.checked_add(d));
    let slow = rate_deadline(since, t.rate_grace, bytes, rate);
    let at = total.into_iter().chain(slow).min()?;
    Some(Deadline { kind, at })
}
