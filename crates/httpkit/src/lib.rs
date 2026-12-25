//! httpkit: a sans-I/O HTTP/1.1 server core, with a small client in [`client`].
//!
//! Nothing here touches a socket, a clock or a file system. A [`Session`] is fed the bytes a
//! connection received and yields the bytes to send; files come from a [`FileProvider`]. It parses
//! request heads strictly (request smuggling and header-size limits are first-class), answers
//! `GET` and `HEAD` with `Content-Length`, a single byte range and persistent connections (request
//! content is refused, or read and discarded under [`BodyPolicy::Drain`]), answers `OPTIONS`,
//! chunks content of [unknown length](FileInfo::unknown_length), and maps
//! request targets through a path sandbox. See `PLAN.md` for scope, `README.md` for the behaviours
//! and limits, and `ROADMAP.md` for the obligation matrix.
//!
//! [`conn`] is the general connection: any method, streamed request content, and a response the
//! program writes.

// `hostile.panic`: what the library runs on a peer's bytes must not be able to panic, so the
// constructs that can are denied outside tests. This is here and not in the manifest's lint table
// because that table also covers the test targets. `tests/lint.rs` holds this list in place and
// scans for the panicking calls that clippy has no lint for.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::string_slice,
        clippy::todo,
        clippy::unimplemented,
        clippy::unreachable,
        clippy::unwrap_used
    )
)]

pub mod body;
pub mod chunked;
pub mod chunked_out;
pub mod client;
pub mod cond;
pub mod conn;
pub mod date;
pub mod lifecycle;
mod message;
mod octets;
pub mod provider;
pub mod range;
mod redact;
pub mod redirect;
pub mod request;
pub mod response;
pub mod sandbox;
pub mod session;
pub mod uri;

pub use body::BodyPolicy;
pub use chunked::{ChunkedDecoder, ChunkedError, ChunkedLimits, Progress, TrailerField};
pub use chunked_out::{Framing, encode_chunk, encode_last_chunk, framing_for_unknown_length};
pub use cond::{CondMethod, CondOutcome, EntityTag, Validators, evaluate_preconditions, weak_etag};
pub use date::{
    DateError, HTTP_DATE_LEN, MAX_HTTP_DATE_SECS, format_http_date, parse_http_date,
    write_http_date,
};
pub use lifecycle::{CloseReason, CloseStage, Deadline, DeadlineKind, Timeouts};
pub use provider::{FileInfo, FileProvider, MemoryFiles};
pub use range::{RangeOutcome, evaluate_range};
pub use request::{Authority, Host, Limits, Method, ParseError, Request, Version, parse_head};
pub use response::{ResponseError, Status, encode_head};
pub use sandbox::{Alias, PathError, PathProfile, SafePath, sanitize_path, sanitize_path_with};
pub use session::{Config, ContentTypeFn, Session, octet_stream};

/// The name of this crate, as Cargo knows it.
#[must_use]
pub const fn name() -> &'static str {
    env!("CARGO_PKG_NAME")
}

#[cfg(test)]
mod tests {
    #[test]
    fn name_is_the_package_name() {
        assert_eq!(super::name(), "httpkit");
    }
}
