//! `hostile.limits`: every field of `Limits` and `ChunkedLimits` at its value (accepted) and one
//! over it (refused), at the defaults, and the list in `docs/limits.md` matching the code.
#![allow(missing_docs)]

mod hostile_common;
mod hostile_shared_corpus;
mod hostile_shared_lex;

use std::fmt::Write as _;
use std::path::Path;

use hostile_common::{run_one_shot, statuses};
use hostile_shared_corpus::{head_of, head_with_fields, request_line_of};
use httpkit::client::ClientLimits;
use httpkit::sandbox::{MAX_PATH_LEN, MAX_SEGMENT_LEN, MAX_SEGMENTS};
use httpkit::{
    ChunkedDecoder, ChunkedError, ChunkedLimits, Limits, ParseError, PathError, Progress,
    parse_head, sanitize_path,
};

/// The parser and the session (default configuration) on the same head.
fn check(head: &str, want: Result<(), ParseError>) {
    let got = parse_head(head.as_bytes(), &Limits::default()).map(|_| ());
    assert_eq!(got, want, "parser, {} octets", head.len());
    let status = want.map_or_else(ParseError::status, |()| 200);
    let run = run_one_shot(head.as_bytes());
    assert_eq!(statuses(&run.out), [status], "session, {}", head.len());
    assert_eq!(run.closed, want.is_err());
}

#[test]
fn hostile_limits_max_request_line_at_and_one_over() {
    let n = Limits::default().max_request_line;
    let head = |n| format!("{}\r\nHost: h\r\n\r\n", request_line_of(n));
    check(&head(n), Ok(()));
    check(&head(n + 1), Err(ParseError::RequestLineTooLong));
}

#[test]
fn hostile_limits_max_header_line_at_and_one_over() {
    let n = Limits::default().max_header_line;
    let head = |n: usize| {
        format!(
            "GET /x HTTP/1.1\r\nHost: h\r\nX: {}\r\n\r\n",
            "a".repeat(n - 3)
        )
    };
    check(&head(n), Ok(()));
    check(&head(n + 1), Err(ParseError::HeadTooLarge));
}

#[test]
fn hostile_limits_max_headers_at_and_one_over() {
    let n = Limits::default().max_headers;
    check(&head_with_fields(n), Ok(()));
    check(&head_with_fields(n + 1), Err(ParseError::HeadTooLarge));
}

#[test]
fn hostile_limits_max_head_at_and_one_over() {
    let l = Limits::default();
    // Field lines well under their own limit, so only the total can refuse.
    let head = |n| head_of(n, 1000);
    check(&head(l.max_head), Ok(()));
    check(&head(l.max_head + 1), Err(ParseError::HeadTooLarge));
}

/// The sandbox caps are constants, not `Limits` fields; they are listed in `docs/limits.md` too.
#[test]
fn hostile_limits_sandbox_constants_at_and_one_over() {
    // Segments of 200 octets stay under the segment cap while the path reaches its own.
    let path = |n: usize| {
        let mut p = format!("/{}", "a".repeat(200)).repeat(n / 201);
        p.push('/');
        p.push_str(&"b".repeat(n - p.len()));
        p
    };
    assert_eq!(path(MAX_PATH_LEN).len(), MAX_PATH_LEN);
    assert!(sanitize_path(&path(MAX_PATH_LEN)).is_ok());
    assert_eq!(
        sanitize_path(&path(MAX_PATH_LEN + 1)),
        Err(PathError::TooLong)
    );
    assert!(sanitize_path(&"/a".repeat(MAX_SEGMENTS)).is_ok());
    assert_eq!(
        sanitize_path(&"/a".repeat(MAX_SEGMENTS + 1)),
        Err(PathError::TooManySegments)
    );
    assert!(sanitize_path(&format!("/{}", "a".repeat(MAX_SEGMENT_LEN))).is_ok());
    assert_eq!(
        sanitize_path(&format!("/{}", "a".repeat(MAX_SEGMENT_LEN + 1))),
        Err(PathError::SegmentTooLong)
    );
}

fn decode(input: &[u8]) -> Result<Progress, ChunkedError> {
    let mut d = ChunkedDecoder::new(ChunkedLimits::default());
    d.feed_with(input, |_| {}).map(|(_, p)| p)
}

#[test]
fn hostile_limits_chunked_max_body_at_and_one_over() {
    let n = ChunkedLimits::default().max_body;
    let message = |n: u64| {
        let mut m = format!("{n:x}\r\n").into_bytes();
        m.resize(m.len() + usize::try_from(n).unwrap(), b'x');
        m.extend_from_slice(b"\r\n0\r\n\r\n");
        m
    };
    assert_eq!(decode(&message(n)), Ok(Progress::Done));
    assert_eq!(decode(&message(n + 1)), Err(ChunkedError::BodyTooLarge));
}

#[test]
fn hostile_limits_chunked_max_size_line_at_and_one_over() {
    let n = ChunkedLimits::default().max_size_line;
    let message = |n: usize| format!("{}1\r\nx\r\n0\r\n\r\n", "0".repeat(n - 1));
    assert_eq!(decode(message(n).as_bytes()), Ok(Progress::Done));
    assert_eq!(
        decode(message(n + 1).as_bytes()),
        Err(ChunkedError::SizeLineTooLong)
    );
}

#[test]
fn hostile_limits_chunked_max_ext_total_at_and_one_over() {
    let n = ChunkedLimits::default().max_chunk_ext_total;
    // Extensions of 1000 octets each (a size line stays under its own limit), then the rest.
    let message = |total: usize| {
        let mut m = String::new();
        let mut left = total;
        while left > 0 {
            let take = if left > 1001 { 1000 } else { left };
            write!(m, "1;{}\r\nx\r\n", "a".repeat(take - 1)).unwrap();
            left -= take;
        }
        m.push_str("0\r\n\r\n");
        m
    };
    assert_eq!(decode(message(n).as_bytes()), Ok(Progress::Done));
    assert_eq!(
        decode(message(n + 1).as_bytes()),
        Err(ChunkedError::ExtensionsTooLarge)
    );
}

#[test]
fn hostile_limits_chunked_max_trailer_total_at_and_one_over() {
    let n = ChunkedLimits::default().max_trailer_total;
    // One field: "A:" + value + CRLF.
    let message = |n: usize| format!("0\r\nA:{}\r\n\r\n", "v".repeat(n - 4));
    assert_eq!(decode(message(n).as_bytes()), Ok(Progress::Done));
    assert_eq!(
        decode(message(n + 1).as_bytes()),
        Err(ChunkedError::TrailerTooLarge)
    );
}

#[test]
fn hostile_limits_chunked_max_trailer_fields_at_and_one_over() {
    let n = ChunkedLimits::default().max_trailer_fields;
    let message = |n: usize| format!("0\r\n{}\r\n", "A:b\r\n".repeat(n));
    assert_eq!(decode(message(n).as_bytes()), Ok(Progress::Done));
    assert_eq!(
        decode(message(n + 1).as_bytes()),
        Err(ChunkedError::TrailerTooManyFields)
    );
}

#[test]
fn hostile_limits_chunked_max_overhead_at_and_one_over() {
    let n = ChunkedLimits::default().max_chunk_overhead;
    let chunks = (n - 5) / 5;
    // Each one-octet chunk costs 5 framing octets; leading zeros of the last chunk make up the
    // remainder of the budget exactly.
    let message = |framing: usize| {
        let zeros = framing - 5 * chunks - 4;
        format!(
            "{}{}\r\n\r\n",
            "1\r\nx\r\n".repeat(chunks),
            "0".repeat(zeros)
        )
    };
    let at = message(n);
    assert_eq!(at.len() - chunks, n, "framing octets");
    assert_eq!(decode(at.as_bytes()), Ok(Progress::Done));
    assert_eq!(
        decode(message(n + 1).as_bytes()),
        Err(ChunkedError::OverheadExceeded)
    );
}

/// `docs/limits.md` has one table row per field, `| `name` | default |`, read from the `Debug`
/// form of the defaults so that a new or changed field fails here. The document is not part of
/// the published package, so outside the repository there is nothing to check.
#[test]
fn hostile_limits_every_field_and_default_is_listed_in_docs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if !root.join("crates/httpkit").is_dir() {
        return;
    }
    let doc = std::fs::read_to_string(root.join("docs/limits.md")).expect("docs/limits.md");
    let mut fields = 0;
    for (name, debug) in [
        ("Limits", format!("{:?}", Limits::default())),
        ("ChunkedLimits", format!("{:?}", ChunkedLimits::default())),
    ] {
        let section = doc
            .split("\n## ")
            .find(|s| s.starts_with(&format!("`{name}`")))
            .unwrap_or_else(|| panic!("no section for {name}"));
        let inner = debug
            .split_once('{')
            .and_then(|(_, r)| r.rsplit_once('}'))
            .expect("struct debug form")
            .0;
        let mut rows = 0;
        for pair in inner.split(',') {
            let (field, value) = pair.split_once(':').expect("field: value");
            let row = format!("| `{}` | {} |", field.trim(), value.trim());
            assert!(section.contains(&row), "{name}: no row starting {row}");
            rows += 1;
        }
        let listed = section.lines().filter(|l| l.starts_with("| `")).count();
        assert_eq!(listed, rows, "{name}: rows for fields that do not exist");
        fields += rows;
    }
    assert_eq!(fields, 10);
    for (constant, value) in [
        ("MAX_PATH_LEN", MAX_PATH_LEN),
        ("MAX_SEGMENTS", MAX_SEGMENTS),
        ("MAX_SEGMENT_LEN", MAX_SEGMENT_LEN),
    ] {
        let row = format!("| `{constant}` | {value} |");
        assert!(doc.contains(&row), "no row starting {row}");
    }
}

#[test]
fn hostile_limits_every_client_field_and_default_is_listed_in_docs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if !root.join("crates/httpkit").is_dir() {
        return;
    }
    let doc = std::fs::read_to_string(root.join("docs/limits.md")).expect("docs/limits.md");
    let section = doc
        .split("\n## ")
        .find(|s| s.starts_with("`ClientLimits`"))
        .expect("a section for ClientLimits");
    // Destructured so that a new field fails to compile until it is listed here.
    let ClientLimits {
        max_head,
        max_fields,
        max_body,
        max_interim,
        max_size_line,
        max_chunk_ext_total,
        max_trailer_total,
        max_trailer_fields,
        max_chunk_overhead,
    } = ClientLimits::default();
    let rows = [
        ("max_head", max_head.to_string()),
        ("max_fields", max_fields.to_string()),
        ("max_body", max_body.to_string()),
        ("max_interim", max_interim.to_string()),
        ("max_size_line", max_size_line.to_string()),
        ("max_chunk_ext_total", max_chunk_ext_total.to_string()),
        ("max_trailer_total", max_trailer_total.to_string()),
        ("max_trailer_fields", max_trailer_fields.to_string()),
        ("max_chunk_overhead", max_chunk_overhead.to_string()),
    ];
    for (field, value) in &rows {
        let row = format!("| `{field}` | {value} |");
        assert!(section.contains(&row), "no row starting {row}");
    }
    let listed = section.lines().filter(|l| l.starts_with("| `")).count();
    assert_eq!(listed, rows.len(), "rows for fields that do not exist");
}
