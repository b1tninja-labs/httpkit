//! `res.range.parse`, `res.range.multi` (owner decision D5) and the behaviour half of
//! `res.range.dos` and `hdr.range-count`.
mod rows_common;

use httpkit::{RangeOutcome, evaluate_range};
use rows_common::{field, get, run, split_head};

use RangeOutcome::{Full, Partial, Unsatisfiable};

const LEN: u64 = 100;

/// The file sent once, whole, with 200 and nothing that says "range".
fn assert_whole(range_lines: &str) {
    let (out, closed) = run(&get("/a.txt", range_lines));
    let (head, body) = split_head(&out);
    assert!(
        head.starts_with("HTTP/1.1 200 OK\r\n"),
        "{range_lines:?} {head}"
    );
    assert_eq!(
        field(head, "Content-Length"),
        Some("100"),
        "{range_lines:?}"
    );
    assert_eq!(field(head, "Content-Range"), None, "{range_lines:?}");
    assert_eq!(body, (0..100u8).collect::<Vec<_>>(), "{range_lines:?}");
    assert!(!closed, "{range_lines:?}");
}

#[test]
fn res_range_parse_the_three_forms_with_optional_whitespace_after_the_equals_sign() {
    for ws in ["", " ", "\t", "  \t "] {
        for (spec, start, end) in [("10-19", 10, 19), ("90-", 90, 99), ("-10", 90, 99)] {
            let value = format!("bytes={ws}{spec}");
            assert_eq!(
                evaluate_range(Some(&value), LEN),
                Partial { start, end },
                "{value:?}"
            );
            let (out, _) = run(&get("/a.txt", &format!("Range: {value}\r\n")));
            let (head, _) = split_head(&out);
            assert!(head.starts_with("HTTP/1.1 206 "), "{value:?} {head}");
        }
    }
}

#[test]
fn res_range_parse_what_is_not_understood_is_ignored_never_an_error() {
    for value in [
        "items=0-1",
        "seconds=1-2",
        "bytess=0-1",
        "byte=0-1",
        "bytes",
        "bytes=",
        "bytes= ",
        "bytes=-",
        "bytes=1",
        "bytes=a-b",
        "bytes=1-b",
        "bytes=a-1",
        "bytes=1-2-3",
        "bytes=--1",
        "bytes=+1-2",
        "bytes =0-1",
        "bytes=0 -1",
        "bytes=0- 1",
        "0-1",
        "=0-1",
        // first-pos above last-pos is invalid, not unsatisfiable.
        "bytes=5-4",
        "bytes=200-199",
    ] {
        assert_eq!(evaluate_range(Some(value), LEN), Full, "{value:?}");
        assert_whole(&format!("Range: {value}\r\n"));
    }
    // Two field lines, equal or not, each valid by itself.
    assert_whole("Range: bytes=0-1\r\nRange: bytes=0-1\r\n");
    assert_whole("Range: bytes=0-1\r\nRange: bytes=5-6\r\n");
    assert_whole("Range: bytes=0-1\r\nrange: nonsense\r\n");
}

/// RFC 9110 section 14.1.2 paragraph 13: large numerals must not cause conversion errors. Two that
/// both exceed 64 bits still have an order.
#[test]
fn res_range_parse_numerals_past_u64_keep_their_order() {
    let big = "100000000000000000000";
    let less = "99999999999999999999";
    assert_eq!(
        evaluate_range(Some(&format!("bytes={big}-{less}")), LEN),
        Full
    );
    assert_eq!(
        evaluate_range(Some(&format!("bytes={less}-{big}")), LEN),
        Unsatisfiable
    );
    assert_eq!(
        evaluate_range(Some(&format!("bytes={big}-{big}")), LEN),
        Unsatisfiable
    );
    // Same length, a later digit decides; leading zeros do not count.
    assert_eq!(
        evaluate_range(Some("bytes=99999999999999999999-99999999999999999998"), LEN),
        Full
    );
    assert_eq!(evaluate_range(Some("bytes=0005-4"), LEN), Full);
    assert_eq!(
        evaluate_range(Some("bytes=4-0005"), LEN),
        Partial { start: 4, end: 5 }
    );
    assert_eq!(
        evaluate_range(Some("bytes=004-5"), LEN),
        Partial { start: 4, end: 5 }
    );
    assert_eq!(
        evaluate_range(Some("bytes=10-9"), LEN),
        Full,
        "the longer numeral is the larger one"
    );
}

/// What the crate does with one numeral over the width: it saturates (`res.range.single`). The
/// text of `res.range.parse` says "ignore the header"; the two rows disagree.
#[test]
fn res_range_parse_a_single_numeral_over_the_width_saturates() {
    let over = "18446744073709551616";
    assert_eq!(
        evaluate_range(Some(&format!("bytes={over}-")), LEN),
        Unsatisfiable
    );
    assert_eq!(
        evaluate_range(Some(&format!("bytes=0-{over}")), LEN),
        Partial { start: 0, end: 99 }
    );
    assert_eq!(
        evaluate_range(Some(&format!("bytes=-{over}")), LEN),
        Partial { start: 0, end: 99 }
    );
}

#[test]
fn res_range_multi_more_than_one_range_is_the_whole_file_with_200() {
    for value in [
        "bytes=0-1,2-3",
        "bytes=0-1, 2-3",
        "bytes= 0-9, 40-49, -10",
        "bytes=0-0,-1",
        "bytes=50-60,0-10",
        "bytes=0-,0-",
        "bytes=-5,-5",
        "bytes=0-1,200-",
        // None satisfiable: still the whole file, not 416.
        "bytes=200-,300-",
        // One bad member.
        "bytes=0-1,x",
    ] {
        assert_eq!(evaluate_range(Some(value), LEN), Full, "{value:?}");
        assert_whole(&format!("Range: {value}\r\n"));
    }
}

/// RFC 9110 section 17.15: the shapes a server ought to ignore, coalesce or reject. The response
/// is one copy of the file, whatever is asked.
#[test]
fn res_range_dos_overlapping_and_disordered_sets_cost_one_copy_of_the_file() {
    let overlapping = "0-,".repeat(2000);
    let small_descending = (0..900u32)
        .rev()
        .map(|i| format!("{i}-{i}"))
        .collect::<Vec<_>>()
        .join(",");
    for set in [
        "0-9,0-9,0-9".to_owned(),
        "0-99,1-99,2-99".to_owned(),
        overlapping.trim_end_matches(',').to_owned(),
        small_descending,
    ] {
        let value = format!("bytes={set}");
        assert!(value.len() < 8000);
        assert_eq!(evaluate_range(Some(&value), LEN), Full);
        assert_whole(&format!("Range: {value}\r\n"));
    }
}

/// The half of `hdr.range-count` that exists: a `Range` line obeys the field limits before anything
/// looks at it.
#[test]
fn hdr_range_count_a_range_line_over_the_field_limit_is_431_before_evaluation() {
    let max = httpkit::Limits::default().max_header_line;
    let line = |n: usize| {
        let mut s = String::from("Range: bytes=0-0");
        while s.len() < n {
            s.push('0');
        }
        s + "\r\n"
    };
    let (out, _) = run(&get("/a.txt", &line(max)));
    assert!(split_head(&out).0.starts_with("HTTP/1.1 206 "));
    let (out, closed) = run(&get("/a.txt", &line(max + 1)));
    assert!(split_head(&out).0.starts_with("HTTP/1.1 431 "));
    assert!(closed);
}
