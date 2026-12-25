//! Chunked transfer coding decoder for request bodies: sans-I/O, resumable at any byte, bounded.
//!
//! [`ChunkedDecoder`] reads the `chunked-body` of RFC 9112 section 7.1 a byte at a time through a
//! small state machine, so the input may be cut anywhere (inside a size line, inside an
//! extension, between the CR and the LF of a terminator) and the result is the same. Chunk data
//! is handed on as it arrives and never buffered; the only state that grows is the trailer
//! section, which is capped by [`ChunkedLimits::max_trailer_total`].
//!
//! It is deliberately stricter than RFC 9112 requires where leniency is a smuggling risk
//! (section 11.2 of RFC 9112 says the framing rules exist to reduce it):
//!
//! * `chunk-size` is `1*HEXDIG` (section 7.1 paragraph 2): no sign, no `0x`, no whitespace, and
//!   a value that does not fit a `u64` is an error, never a wrap (section 7.1 paragraph 5);
//! * a bare LF or a bare CR is refused everywhere in the framing (RFC 9112 section 2.2
//!   paragraphs 3 and 4 allow refusal);
//! * chunk extensions follow the section 7.1.1 grammar, are otherwise ignored (section 7.1.1
//!   paragraph 4: unrecognised ones MUST be ignored), and obs-text inside a quoted-string is
//!   refused;
//! * trailer fields follow the field-line rules of RFC 9112 section 5 (no whitespace before the
//!   colon, no obs-fold) and the value rules of RFC 9110 section 5.5 (printable ASCII, SP and
//!   HTAB only), and are returned separately, never merged anywhere (RFC 9112 section 7.1.2
//!   paragraph 3).
//!
//! Every limit is "more than N is an error"; a value exactly equal to the limit is accepted.

use core::fmt;

use crate::message::is_tchar;
use crate::{octets, redact};

/// Limits applied while decoding. Exceeding one is an error, never a truncation.
///
/// RFC 9112 section 7.1.1 paragraph 4 and RFC 9110 section 17.5 paragraph 4 ("chunk lengths")
/// say a recipient ought to limit these elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkedLimits {
    /// Largest decoded body in octets. A chunk whose size would take the total past this is
    /// refused when its size line ends, before any of its data is read.
    pub max_body: u64,
    /// Longest chunk-size line (digits and extensions), excluding the CRLF.
    pub max_size_line: usize,
    /// Most extension octets in the whole message (everything after the size digits of every
    /// size line, excluding the CRLF).
    pub max_chunk_ext_total: usize,
    /// Most octets in the trailer section: every field line including its CRLF, excluding the
    /// final empty line. Zero means no trailer field is accepted.
    pub max_trailer_total: usize,
    /// Most trailer field lines.
    pub max_trailer_fields: usize,
    /// Most framing octets in the message: every octet that is not chunk data (size lines,
    /// extensions, the CRLF after each chunk, the trailer section and the final empty line).
    /// This bounds the work a body of many tiny chunks can cost.
    pub max_chunk_overhead: usize,
}

impl Default for ChunkedLimits {
    fn default() -> Self {
        Self {
            max_body: 16 * 1024 * 1024,
            max_size_line: 1024,
            max_chunk_ext_total: 4096,
            max_trailer_total: 8192,
            max_trailer_fields: 32,
            max_chunk_overhead: 256 * 1024,
        }
    }
}

/// How far decoding has got after a [`ChunkedDecoder::feed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// All input was consumed and the body is not complete.
    NeedMore,
    /// The final empty line has been read; the body is complete. Input after it is not consumed.
    Done,
}

/// Why a chunked body was refused. Every variant means the connection cannot be resynchronised
/// and should be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkedError {
    /// A chunk-size line is empty or has a byte that is not a hex digit, `;`, SP, HTAB or CR
    /// where one is required (sign, `0x`, leading whitespace, NUL).
    ChunkSizeSyntax,
    /// The chunk size does not fit a `u64`.
    ChunkSizeOverflow,
    /// The body would exceed [`ChunkedLimits::max_body`].
    BodyTooLarge,
    /// A chunk-size line is longer than [`ChunkedLimits::max_size_line`].
    SizeLineTooLong,
    /// A chunk extension does not match the RFC 9112 section 7.1.1 grammar.
    ExtensionSyntax,
    /// Extensions exceed [`ChunkedLimits::max_chunk_ext_total`].
    ExtensionsTooLarge,
    /// The chunk data is not followed by CRLF.
    DataTerminator,
    /// A LF that is not preceded by CR.
    BareLf,
    /// A CR that is not followed by LF.
    BareCr,
    /// Framing octets exceed [`ChunkedLimits::max_chunk_overhead`].
    OverheadExceeded,
    /// A trailer field name or the colon is malformed, or a line starts with whitespace
    /// (obs-fold) or a control octet.
    TrailerSyntax,
    /// A trailer field value contains an octet other than VCHAR, SP or HTAB.
    TrailerValue,
    /// The trailer section exceeds [`ChunkedLimits::max_trailer_total`].
    TrailerTooLarge,
    /// More than [`ChunkedLimits::max_trailer_fields`] trailer fields.
    TrailerTooManyFields,
    /// The input ended before the body was complete (reported by [`ChunkedDecoder::finish`]).
    Truncated,
}

impl ChunkedError {
    /// True when the error is a configured limit rather than a malformed message, so a caller
    /// can answer 4xx for the size class and 400 for the syntax class.
    #[must_use]
    pub const fn is_limit(self) -> bool {
        matches!(
            self,
            Self::BodyTooLarge
                | Self::SizeLineTooLong
                | Self::ExtensionsTooLarge
                | Self::OverheadExceeded
                | Self::TrailerTooLarge
                | Self::TrailerTooManyFields
        )
    }
}

impl fmt::Display for ChunkedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ChunkSizeSyntax => "malformed chunk size",
            Self::ChunkSizeOverflow => "chunk size does not fit 64 bits",
            Self::BodyTooLarge => "chunked body exceeds the limit",
            Self::SizeLineTooLong => "chunk-size line too long",
            Self::ExtensionSyntax => "malformed chunk extension",
            Self::ExtensionsTooLarge => "chunk extensions exceed the limit",
            Self::DataTerminator => "chunk data not followed by CRLF",
            Self::BareLf => "bare LF in chunked framing",
            Self::BareCr => "bare CR in chunked framing",
            Self::OverheadExceeded => "chunk framing overhead exceeds the limit",
            Self::TrailerSyntax => "malformed trailer field",
            Self::TrailerValue => "invalid octet in trailer field value",
            Self::TrailerTooLarge => "trailer section exceeds the limit",
            Self::TrailerTooManyFields => "too many trailer fields",
            Self::Truncated => "chunked body ended early",
        })
    }
}

impl core::error::Error for ChunkedError {}

/// A trailer field, kept apart from the header section (RFC 9112 section 7.1.2 paragraph 3).
#[derive(Clone, PartialEq, Eq)]
pub struct TrailerField {
    /// The field name as received (case is not folded).
    pub name: String,
    /// The field value without leading or trailing whitespace.
    pub value: String,
}

/// A credential value is redacted.
impl fmt::Debug for TrailerField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, value } = self;
        f.debug_struct("TrailerField")
            .field("name", &redact::name(name))
            .field("value", &redact::value(name, value, &[]))
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Start of a size line: the first hex digit.
    SizeFirst,
    /// Inside the digits (at least one seen).
    SizeDigits,
    /// After the CR of a size line.
    SizeLf,
    /// Between extension elements; `ws` is true if BWS was just read, `eq_ok` if a name just
    /// ended so `=` may follow.
    ExtSep {
        ws: bool,
        eq_ok: bool,
    },
    /// After `;`, before a name.
    ExtNameBws,
    ExtName,
    /// After `=`, before a value.
    ExtValBws,
    ExtValToken,
    ExtValQuoted,
    ExtQuotedPair,
    /// Chunk data, this many octets left.
    Data(u64),
    DataCr,
    DataLf,
    /// Start of a trailer line (or the final empty line).
    TrailerStart,
    TrailerName,
    TrailerOws,
    TrailerValue,
    TrailerLf,
    /// After the CR of the final empty line.
    FinalLf,
    Done,
}

/// A resumable decoder for a chunked request body.
///
/// ```
/// use httpkit::chunked::{ChunkedDecoder, ChunkedLimits, Progress};
///
/// let mut d = ChunkedDecoder::new(ChunkedLimits::default());
/// let mut body = Vec::new();
/// let (used, progress) = d.feed(b"5\r\nhello\r\n0\r\n\r\nGET /", &mut body).unwrap();
/// assert_eq!((progress, &body[..], used), (Progress::Done, &b"hello"[..], 15));
/// ```
#[derive(Clone)]
pub struct ChunkedDecoder {
    limits: ChunkedLimits,
    state: State,
    failed: Option<ChunkedError>,
    /// The size being accumulated.
    value: u64,
    /// Sum of the sizes of all chunks whose size line has ended. Invariant: `<= max_body`.
    declared: u64,
    decoded: u64,
    line_len: usize,
    ext_total: usize,
    overhead: usize,
    trailer_total: usize,
    trailer_count: usize,
    name: String,
    val: String,
    trailers: Vec<TrailerField>,
}

/// The trailer value being read is only counted.
impl fmt::Debug for ChunkedDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            limits,
            state,
            failed,
            value,
            declared,
            decoded,
            line_len,
            ext_total,
            overhead,
            trailer_total,
            trailer_count,
            name,
            val,
            trailers,
        } = self;
        f.debug_struct("ChunkedDecoder")
            .field("limits", limits)
            .field("state", state)
            .field("failed", failed)
            .field("value", value)
            .field("declared", declared)
            .field("decoded", decoded)
            .field("line_len", line_len)
            .field("ext_total", ext_total)
            .field("overhead", overhead)
            .field("trailer_total", trailer_total)
            .field("trailer_count", trailer_count)
            .field("name", name)
            .field("val", &redact::Octets(val.len()))
            .field("trailers", trailers)
            .finish()
    }
}

const fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(b.wrapping_sub(b'a' - 10)),
        b'A'..=b'F' => Some(b.wrapping_sub(b'A' - 10)),
        _ => None,
    }
}

const fn is_ws(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

const fn is_vchar(b: u8) -> bool {
    matches!(b, 0x21..=0x7E)
}

/// The error for an unexpected octet: a LF is always a bare LF, anything else is `other`.
const fn unexpected(b: u8, other: ChunkedError) -> ChunkedError {
    if b == b'\n' {
        ChunkedError::BareLf
    } else {
        other
    }
}

impl ChunkedDecoder {
    /// A decoder positioned at the first chunk-size line.
    #[must_use]
    pub const fn new(limits: ChunkedLimits) -> Self {
        Self {
            limits,
            state: State::SizeFirst,
            failed: None,
            value: 0,
            declared: 0,
            decoded: 0,
            line_len: 0,
            ext_total: 0,
            overhead: 0,
            trailer_total: 0,
            trailer_count: 0,
            name: String::new(),
            val: String::new(),
            trailers: Vec::new(),
        }
    }

    /// Feeds `input`, appending decoded chunk data to `out`.
    ///
    /// Returns the octets consumed and the progress. On [`Progress::NeedMore`] all of `input`
    /// was consumed; on [`Progress::Done`] the octets after the final empty line are not.
    /// After an error, or after `Done`, further calls consume nothing and repeat the outcome.
    /// Octets of chunk data that precede an error have already been appended.
    ///
    /// # Errors
    ///
    /// Any [`ChunkedError`] other than `Truncated`. The decoder stays failed.
    pub fn feed(
        &mut self,
        input: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(usize, Progress), ChunkedError> {
        self.feed_with(input, |data| out.extend_from_slice(data))
    }

    /// Like [`feed`](Self::feed) but hands each run of chunk data to `sink` instead of
    /// collecting it, so the caller never needs to hold a body.
    ///
    /// # Errors
    ///
    /// As for [`feed`](Self::feed).
    pub fn feed_with<F: FnMut(&[u8])>(
        &mut self,
        input: &[u8],
        mut sink: F,
    ) -> Result<(usize, Progress), ChunkedError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        let mut i = 0;
        while i < input.len() && self.state != State::Done {
            if let State::Data(left) = self.state {
                let rest = octets::after(input, i);
                let take = usize::try_from(left).map_or(rest.len(), |l| l.min(rest.len()));
                sink(octets::upto(rest, take));
                i = i.saturating_add(take);
                let took = u64::try_from(take).unwrap_or(u64::MAX);
                self.decoded = self.decoded.saturating_add(took);
                let left = left.saturating_sub(took);
                self.state = if left == 0 {
                    State::DataCr
                } else {
                    State::Data(left)
                };
                continue;
            }
            let Some(&b) = input.get(i) else {
                break;
            };
            i = i.saturating_add(1);
            if let Err(e) = self.step(b) {
                self.failed = Some(e);
                return Err(e);
            }
        }
        let progress = if self.state == State::Done {
            Progress::Done
        } else {
            Progress::NeedMore
        };
        Ok((i, progress))
    }

    /// Call when the peer closed the connection: `Ok` only if the body was complete.
    ///
    /// # Errors
    ///
    /// The error the decoder already failed with, or [`ChunkedError::Truncated`].
    pub fn finish(&self) -> Result<(), ChunkedError> {
        match (self.failed, self.state) {
            (Some(e), _) => Err(e),
            (None, State::Done) => Ok(()),
            (None, _) => Err(ChunkedError::Truncated),
        }
    }

    /// True once the final empty line has been read.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }

    /// Octets of chunk data produced so far.
    #[must_use]
    pub const fn decoded_len(&self) -> u64 {
        self.decoded
    }

    /// Framing octets consumed so far (counted against [`ChunkedLimits::max_chunk_overhead`]).
    #[must_use]
    pub const fn overhead(&self) -> usize {
        self.overhead
    }

    /// The trailer fields read so far, in order of arrival.
    #[must_use]
    pub fn trailers(&self) -> &[TrailerField] {
        &self.trailers
    }

    /// Takes the trailer fields read so far, leaving none.
    pub fn take_trailers(&mut self) -> Vec<TrailerField> {
        core::mem::take(&mut self.trailers)
    }

    fn count_ext(&mut self) -> Result<(), ChunkedError> {
        self.ext_total = self.ext_total.saturating_add(1);
        if self.ext_total > self.limits.max_chunk_ext_total {
            return Err(ChunkedError::ExtensionsTooLarge);
        }
        Ok(())
    }

    /// Consumes one framing octet (never chunk data).
    fn step(&mut self, b: u8) -> Result<(), ChunkedError> {
        use ChunkedError as E;
        self.overhead = self.overhead.saturating_add(1);
        if self.overhead > self.limits.max_chunk_overhead {
            return Err(E::OverheadExceeded);
        }
        // Size-line length and trailer-section size are charged before the octet is judged.
        let in_size_line = matches!(
            self.state,
            State::SizeFirst
                | State::SizeDigits
                | State::ExtSep { .. }
                | State::ExtNameBws
                | State::ExtName
                | State::ExtValBws
                | State::ExtValToken
                | State::ExtValQuoted
                | State::ExtQuotedPair
        );
        if in_size_line && b != b'\r' {
            self.line_len = self.line_len.saturating_add(1);
            if self.line_len > self.limits.max_size_line {
                return Err(E::SizeLineTooLong);
            }
        }
        let in_ext = in_size_line && !matches!(self.state, State::SizeFirst | State::SizeDigits);
        if in_ext && b != b'\r' {
            self.count_ext()?;
        }
        let in_trailer = match self.state {
            State::TrailerStart => b != b'\r',
            State::TrailerName | State::TrailerOws | State::TrailerValue | State::TrailerLf => true,
            _ => false,
        };
        if in_trailer {
            self.trailer_total = self.trailer_total.saturating_add(1);
            if self.trailer_total > self.limits.max_trailer_total {
                return Err(E::TrailerTooLarge);
            }
        }

        match self.state {
            State::Data(_) | State::Done => Ok(()),
            State::TrailerStart
            | State::TrailerName
            | State::TrailerOws
            | State::TrailerValue
            | State::TrailerLf
            | State::FinalLf => self.step_trailer(b),
            _ => self.step_size_line(b),
        }
    }

    /// One octet of a size line, its extensions and the CRLF after chunk data.
    fn step_size_line(&mut self, b: u8) -> Result<(), ChunkedError> {
        use ChunkedError as E;
        match self.state {
            State::SizeFirst => {
                let d = hex_value(b).ok_or(unexpected(b, E::ChunkSizeSyntax))?;
                self.push_digit(d)?;
                self.state = State::SizeDigits;
            }
            State::SizeDigits => {
                if let Some(d) = hex_value(b) {
                    self.push_digit(d)?;
                } else {
                    match b {
                        b';' => {
                            self.count_ext()?;
                            self.state = State::ExtNameBws;
                        }
                        b' ' | b'\t' => {
                            self.count_ext()?;
                            self.state = State::ExtSep {
                                ws: true,
                                eq_ok: false,
                            };
                        }
                        b'\r' => self.state = State::SizeLf,
                        _ => return Err(unexpected(b, E::ChunkSizeSyntax)),
                    }
                }
            }
            State::ExtSep { .. }
            | State::ExtNameBws
            | State::ExtName
            | State::ExtValBws
            | State::ExtValToken
            | State::ExtValQuoted
            | State::ExtQuotedPair => return self.step_ext(b),
            State::SizeLf => {
                if b != b'\n' {
                    return Err(E::BareCr);
                }
                self.end_size_line()?;
            }
            State::DataCr => match b {
                b'\r' => self.state = State::DataLf,
                _ => return Err(unexpected(b, E::DataTerminator)),
            },
            State::DataLf => {
                if b != b'\n' {
                    return Err(E::BareCr);
                }
                self.state = State::SizeFirst;
            }
            _ => {}
        }
        Ok(())
    }

    /// One octet of a chunk extension (RFC 9112 section 7.1.1 paragraph 2).
    fn step_ext(&mut self, b: u8) -> Result<(), ChunkedError> {
        use ChunkedError as E;
        match self.state {
            State::ExtSep { ws, eq_ok } => match b {
                b' ' | b'\t' => {
                    self.state = State::ExtSep { ws: true, eq_ok };
                }
                b';' => self.state = State::ExtNameBws,
                b'=' if eq_ok => self.state = State::ExtValBws,
                b'\r' if !ws => self.state = State::SizeLf,
                _ => return Err(unexpected(b, E::ExtensionSyntax)),
            },
            State::ExtNameBws => match b {
                _ if is_ws(b) => {}
                _ if is_tchar(b) => self.state = State::ExtName,
                _ => return Err(unexpected(b, E::ExtensionSyntax)),
            },
            State::ExtName => match b {
                _ if is_tchar(b) => {}
                b' ' | b'\t' => {
                    self.state = State::ExtSep {
                        ws: true,
                        eq_ok: true,
                    };
                }
                b';' => self.state = State::ExtNameBws,
                b'=' => self.state = State::ExtValBws,
                b'\r' => self.state = State::SizeLf,
                _ => return Err(unexpected(b, E::ExtensionSyntax)),
            },
            State::ExtValBws => match b {
                _ if is_ws(b) => {}
                _ if is_tchar(b) => self.state = State::ExtValToken,
                b'"' => self.state = State::ExtValQuoted,
                _ => return Err(unexpected(b, E::ExtensionSyntax)),
            },
            State::ExtValToken => match b {
                _ if is_tchar(b) => {}
                b' ' | b'\t' => {
                    self.state = State::ExtSep {
                        ws: true,
                        eq_ok: false,
                    };
                }
                b';' => self.state = State::ExtNameBws,
                b'\r' => self.state = State::SizeLf,
                _ => return Err(unexpected(b, E::ExtensionSyntax)),
            },
            State::ExtValQuoted => match b {
                b'"' => {
                    self.state = State::ExtSep {
                        ws: false,
                        eq_ok: false,
                    };
                }
                b'\\' => self.state = State::ExtQuotedPair,
                // qdtext without obs-text: HTAB / SP / %x21 / %x23-5B / %x5D-7E
                b'\t' | b' ' | 0x21 | 0x23..=0x5B | 0x5D..=0x7E => {}
                _ => return Err(unexpected(b, E::ExtensionSyntax)),
            },
            State::ExtQuotedPair => {
                if is_ws(b) || is_vchar(b) {
                    self.state = State::ExtValQuoted;
                } else {
                    return Err(unexpected(b, E::ExtensionSyntax));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// One octet of the trailer section.
    fn step_trailer(&mut self, b: u8) -> Result<(), ChunkedError> {
        use ChunkedError as E;
        match self.state {
            State::TrailerStart => {
                if b == b'\r' {
                    self.state = State::FinalLf;
                } else if is_tchar(b) {
                    self.trailer_count = self.trailer_count.saturating_add(1);
                    if self.trailer_count > self.limits.max_trailer_fields {
                        return Err(E::TrailerTooManyFields);
                    }
                    self.name.clear();
                    self.val.clear();
                    self.name.push(char::from(b));
                    self.state = State::TrailerName;
                } else {
                    return Err(unexpected(b, E::TrailerSyntax));
                }
            }
            State::TrailerName => {
                if is_tchar(b) {
                    self.name.push(char::from(b));
                } else if b == b':' {
                    self.state = State::TrailerOws;
                } else {
                    return Err(unexpected(b, E::TrailerSyntax));
                }
            }
            State::TrailerOws => {
                if is_ws(b) {
                } else if b == b'\r' {
                    self.state = State::TrailerLf;
                } else if is_vchar(b) {
                    self.val.push(char::from(b));
                    self.state = State::TrailerValue;
                } else {
                    return Err(unexpected(b, E::TrailerValue));
                }
            }
            State::TrailerValue => {
                if is_ws(b) || is_vchar(b) {
                    self.val.push(char::from(b));
                } else if b == b'\r' {
                    self.state = State::TrailerLf;
                } else {
                    return Err(unexpected(b, E::TrailerValue));
                }
            }
            State::TrailerLf => {
                if b != b'\n' {
                    return Err(E::BareCr);
                }
                let value = self.val.trim_end_matches([' ', '\t']).to_owned();
                self.trailers.push(TrailerField {
                    name: core::mem::take(&mut self.name),
                    value,
                });
                self.state = State::TrailerStart;
            }
            State::FinalLf => {
                if b != b'\n' {
                    return Err(E::BareCr);
                }
                self.state = State::Done;
            }
            _ => {}
        }
        Ok(())
    }

    fn push_digit(&mut self, d: u8) -> Result<(), ChunkedError> {
        self.value = self
            .value
            .checked_mul(16)
            .and_then(|v| v.checked_add(u64::from(d)))
            .ok_or(ChunkedError::ChunkSizeOverflow)?;
        Ok(())
    }

    /// A size line has ended: zero starts the trailer section, anything else must fit the body
    /// limit before one octet of its data is read.
    fn end_size_line(&mut self) -> Result<(), ChunkedError> {
        let size = self.value;
        self.value = 0;
        self.line_len = 0;
        if size == 0 {
            self.state = State::TrailerStart;
            return Ok(());
        }
        // `declared <= max_body` always holds, so the subtraction cannot underflow.
        if size > self.limits.max_body.saturating_sub(self.declared) {
            return Err(ChunkedError::BodyTooLarge);
        }
        self.declared = self.declared.saturating_add(size);
        self.state = State::Data(size);
        Ok(())
    }
}
