//! Every Range form, at the evaluator and through the session.
#![allow(clippy::cast_possible_truncation, clippy::too_many_lines)] // test code: fixture sizes are tiny
mod common;

use common::{A_EFI_LEN, drive_whole, parse_responses, pattern};
use httpkit::{RangeOutcome, evaluate_range};

use RangeOutcome::{Full, Partial, Unsatisfiable};

fn ev(h: &str, len: u64) -> RangeOutcome {
    evaluate_range(Some(h), len)
}

#[test]
fn evaluator_table() {
    // RFC 9110 section 14.1.2 examples, length 10000.
    assert_eq!(ev("bytes=0-499", 10000), Partial { start: 0, end: 499 });
    assert_eq!(
        ev("bytes=500-999", 10000),
        Partial {
            start: 500,
            end: 999
        }
    );
    assert_eq!(
        ev("bytes=-500", 10000),
        Partial {
            start: 9500,
            end: 9999
        }
    );
    assert_eq!(
        ev("bytes=9500-", 10000),
        Partial {
            start: 9500,
            end: 9999
        }
    );
    assert_eq!(
        ev("bytes=0-", 10000),
        Partial {
            start: 0,
            end: 9999
        }
    );
    // last-pos past the end is clamped; suffix longer than the file is the whole file.
    assert_eq!(
        ev("bytes=9000-99999", 10000),
        Partial {
            start: 9000,
            end: 9999
        }
    );
    assert_eq!(
        ev("bytes=-99999", 10000),
        Partial {
            start: 0,
            end: 9999
        }
    );
    assert_eq!(ev("bytes=0-0", 10000), Partial { start: 0, end: 0 });
    assert_eq!(
        ev("bytes=9999-9999", 10000),
        Partial {
            start: 9999,
            end: 9999
        }
    );
    assert_eq!(
        ev("bytes=-1", 10000),
        Partial {
            start: 9999,
            end: 9999
        }
    );
    // Unit is case-insensitive; OWS after "=" accepted (errata 7306); OWS around the value.
    assert_eq!(ev("Bytes=0-1", 10), Partial { start: 0, end: 1 });
    assert_eq!(ev("bytes= 0-1", 10), Partial { start: 0, end: 1 });
    assert_eq!(ev("  bytes=0-1\t", 10), Partial { start: 0, end: 1 });
    // Unsatisfiable.
    assert_eq!(ev("bytes=10000-", 10000), Unsatisfiable);
    assert_eq!(ev("bytes=10000-10001", 10000), Unsatisfiable);
    assert_eq!(ev("bytes=18446744073709551615-", 10000), Unsatisfiable);
    assert_eq!(
        ev("bytes=99999999999999999999999999-", 10000),
        Unsatisfiable
    ); // saturates
    assert_eq!(ev("bytes=-0", 10000), Unsatisfiable);
    // Ignored (whole file): invalid, multiple, other unit, empty representation, absent.
    for h in [
        "bytes=5-4",
        "bytes=",
        "bytes=-",
        "bytes=a-b",
        "bytes=1-2-3",
        "bytes=1",
        "bytes 0-1",
        "bytes=+1-2",
        "bytes=-+1",
        "bytes=0-1,5-6",
        "bytes=0-0,-1",
        "bytes=0-1,",
        "items=0-1",
        "",
        "=0-1",
        "bytes=0x1-2",
        "bytes=1 -2",
        "bytes=1- 2",
    ] {
        assert_eq!(ev(h, 10000), Full, "{h:?}");
    }
    assert_eq!(ev("bytes=0-1", 0), Full);
    assert_eq!(ev("bytes=-5", 0), Full);
    assert_eq!(evaluate_range(None, 10), Full);
}

fn req(range: &str) -> Vec<u8> {
    format!("GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: {range}\r\n\r\n").into_bytes()
}

#[test]
fn session_206_forms() {
    let all = pattern(A_EFI_LEN);
    let cases: &[(&str, usize, usize)] = &[
        ("bytes=0-99", 0, 99),
        ("bytes=900-", 900, 999),
        ("bytes=-100", 900, 999),
        ("bytes=990-5000", 990, 999),
        ("bytes=-5000", 0, 999),
        ("bytes=5-5", 5, 5),
    ];
    for (h, s, e) in cases {
        let (out, closed) = drive_whole(&req(h));
        let r = &parse_responses(&out, &[])[0];
        assert!(!closed);
        assert_eq!(r.status, 206, "{h}");
        assert_eq!(
            r.header("Content-Range"),
            Some(format!("bytes {s}-{e}/{A_EFI_LEN}").as_str())
        );
        assert_eq!(
            r.header("Content-Length"),
            Some((e - s + 1).to_string().as_str())
        );
        assert_eq!(r.body, all[*s..=*e], "{h}");
    }
}

#[test]
fn session_416_and_ignored_forms() {
    let (out, closed) = drive_whole(&req("bytes=1000-"));
    let r = &parse_responses(&out, &[])[0];
    assert_eq!(r.status, 416);
    assert_eq!(r.header("Content-Range"), Some("bytes */1000"));
    assert!(!closed, "416 does not need to close");

    for h in ["bytes=0-1,5-6", "items=1-2", "bytes=9-1", "garbage"] {
        let (out, _) = drive_whole(&req(h));
        let r = &parse_responses(&out, &[])[0];
        assert_eq!(r.status, 200, "{h}");
        assert_eq!(r.body.len(), A_EFI_LEN);
        assert!(r.header("Content-Range").is_none());
    }
}

#[test]
fn range_ignored_for_head_if_range_duplicates_and_empty_files() {
    // HEAD: 200 with the full length, never 206.
    let (out, _) = drive_whole(b"HEAD /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-9\r\n\r\n");
    let r = &parse_responses(&out, &[true])[0];
    assert_eq!((r.status, r.header("Content-Length")), (200, Some("1000")));
    assert_eq!(r.body.len(), 0);
    // If-Range can never match (no validators are issued): whole file.
    let (out, _) = drive_whole(
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-9\r\nIf-Range: \"x\"\r\n\r\n",
    );
    assert_eq!(parse_responses(&out, &[])[0].status, 200);
    // Two Range field lines are ambiguous: ignored.
    let (out, _) = drive_whole(
        b"GET /boot/a.efi HTTP/1.1\r\nHost: h\r\nRange: bytes=0-9\r\nRange: bytes=5-6\r\n\r\n",
    );
    assert_eq!(parse_responses(&out, &[])[0].status, 200);
    // Empty representation: Range ignored, 200 with length 0.
    let (out, _) = drive_whole(b"GET /empty.bin HTTP/1.1\r\nHost: h\r\nRange: bytes=0-9\r\n\r\n");
    let r = &parse_responses(&out, &[])[0];
    assert_eq!((r.status, r.body.len()), (200, 0));
}
