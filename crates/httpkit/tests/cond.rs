//! Conditional requests (`httpkit::cond`), against RFC 9110 sections 5.6.7, 8.8 and 13.

use std::time::{Duration, Instant};

use httpkit::{
    CondMethod, CondOutcome, EntityTag, Method, Validators, evaluate_preconditions,
    format_http_date, weak_etag,
};

use CondMethod::{Get, Head, NoSelection, Other};
use CondOutcome::{NotModified, PreconditionFailed, Proceed, ProceedIgnoringRange};

/// Sun, 06 Nov 1994 08:49:37 GMT, the example instant of RFC 9110 section 5.6.7 paragraph 4.
const MODIFIED: u64 = 784_111_777;
const SAME: &str = "Sun, 06 Nov 1994 08:49:37 GMT";
const EARLIER: &str = "Sun, 06 Nov 1994 08:49:36 GMT";
const LATER: &str = "Sun, 06 Nov 1994 08:49:38 GMT";
/// 2026-12-13T00:00:00Z.
const NOW: u64 = 1_797_120_000;

fn headers(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect()
}

fn tag(text: &str) -> EntityTag<'_> {
    EntityTag::parse(text).expect("a valid entity tag")
}

/// A representation with the strong tag `"v1"`, modified at [`MODIFIED`], strongly.
fn strong() -> Validators<'static> {
    Validators {
        etag: Some(tag("\"v1\"")),
        last_modified: Some(MODIFIED),
        last_modified_is_strong: true,
    }
}

fn eval(method: CondMethod, fields: &[(&str, &str)]) -> CondOutcome {
    evaluate_preconditions(method, &headers(fields), Some(&strong()), Some(NOW))
}

fn get(fields: &[(&str, &str)]) -> CondOutcome {
    eval(Get, fields)
}

// ---- entity tags -----------------------------------------------------------------------------

/// RFC 9110 section 8.8.3 paragraph 2 (the grammar) and paragraph 6 (the examples).
#[test]
fn entity_tag_grammar() {
    let t = tag("\"xyzzy\"");
    assert!(!t.is_weak());
    assert_eq!(t.opaque(), "xyzzy");
    let w = tag("W/\"xyzzy\"");
    assert!(w.is_weak());
    assert_eq!(w.opaque(), "xyzzy");
    assert_eq!(tag("\"\"").opaque(), "");
    // Every `etagc`: "!", "#" to "~" (backslash and comma included), and obs-text.
    assert_eq!(tag("\"!#~\\,é\"").opaque(), "!#~\\,é");
    for bad in [
        "",
        "\"",
        "xyzzy",
        "\"xyzzy",
        "xyzzy\"",
        "\"a b\"",
        "\"a\tb\"",
        "\"a\u{7f}b\"",
        "\"a\u{1}b\"",
        "\"a\"b\"",
        "w/\"a\"",
        "W\"a\"",
        "W/a",
        "W/ \"a\"",
        " \"a\"",
        "\"a\" ",
        "\"a\",",
    ] {
        assert_eq!(EntityTag::parse(bad), None, "{bad:?}");
    }
}

/// RFC 9110 section 8.8.3.2 paragraph 3, table 3, both directions.
#[test]
fn entity_tag_comparison_table() {
    for (a, b, strong, weak) in [
        ("W/\"1\"", "W/\"1\"", false, true),
        ("W/\"1\"", "W/\"2\"", false, false),
        ("W/\"1\"", "\"1\"", false, true),
        ("\"1\"", "\"1\"", true, true),
        ("\"1\"", "\"2\"", false, false),
    ] {
        for (x, y) in [(a, b), (b, a)] {
            assert_eq!(tag(x).strong_eq(&tag(y)), strong, "strong {x} {y}");
            assert_eq!(tag(x).weak_eq(&tag(y)), weak, "weak {x} {y}");
        }
    }
}

#[test]
fn weak_etag_is_weak_and_parses() {
    assert_eq!(weak_etag(0, 0), "W/\"0-0\"");
    assert_eq!(weak_etag(255, 4096), "W/\"ff-1000\"");
    let big = weak_etag(u64::MAX, u64::MAX);
    assert!(tag(&big).is_weak());
    assert_ne!(weak_etag(1, 2), weak_etag(2, 1));
    // Weak: good for If-None-Match, never for If-Match or If-Range (sections 13.1.1, 13.1.5).
    let text = weak_etag(10, MODIFIED);
    let current = Validators {
        etag: Some(tag(&text)),
        ..Validators::default()
    };
    let run = |fields: &[(&str, &str)]| {
        evaluate_preconditions(Get, &headers(fields), Some(&current), None)
    };
    assert_eq!(run(&[("if-none-match", &text)]), NotModified);
    assert_eq!(run(&[("if-match", &text)]), PreconditionFailed);
    assert_eq!(
        run(&[("range", "bytes=0-1"), ("if-range", &text)]),
        ProceedIgnoringRange
    );
}

// ---- single fields ---------------------------------------------------------------------------

/// RFC 9110 section 13.1.1.
#[test]
fn if_match() {
    for (value, want) in [
        ("*", Proceed),
        ("\"v1\"", Proceed),
        ("\"v0\", \"v1\"", Proceed),
        ("\"v1\",\"v0\"", Proceed),
        (" , \"v0\" ,\t, \"v1\" , ", Proceed),
        ("\"v0\"", PreconditionFailed),
        ("W/\"v1\"", PreconditionFailed),
        ("", PreconditionFailed),
        (",", PreconditionFailed),
        ("v1", PreconditionFailed),
        // one bad member spoils the field, before or after the match
        ("\"v1\", junk", PreconditionFailed),
        ("junk, \"v1\"", PreconditionFailed),
        ("\"v1\" \"v0\"", PreconditionFailed),
        ("\"v1\";", PreconditionFailed),
        ("*, \"v1\"", PreconditionFailed),
        ("\"v1\", *", PreconditionFailed),
        ("*, *", PreconditionFailed),
        ("*,", PreconditionFailed),
    ] {
        for method in [Get, Head, Other] {
            assert_eq!(eval(method, &[("if-match", value)]), want, "{value:?}");
        }
    }
}

/// RFC 9110 section 13.1.2: weak comparison; false is 304 for GET and HEAD, 412 otherwise.
#[test]
fn if_none_match() {
    for (value, matched) in [
        ("*", true),
        ("\"v1\"", true),
        ("W/\"v1\"", true),
        ("W/\"v0\", W/\"v1\"", true),
        ("\"v1\", \"v0\"", true),
        (",,\"v1\",,", true),
        ("\"v0\"", false),
        ("\"V1\"", false),
        ("\"v1 \"", false),
        ("", false),
        ("v1", false),
        ("\"v1\", junk", false),
        // no closing quote: what follows the space is not a separator
        ("\"v1 , \"v0\"", false),
        ("junk, \"v1\"", false),
        ("*, \"v1\"", false),
        ("W/*", false),
    ] {
        let fields = [("if-none-match", value)];
        let (read, write) = if matched {
            (NotModified, PreconditionFailed)
        } else {
            (Proceed, Proceed)
        };
        assert_eq!(eval(Get, &fields), read, "{value:?}");
        assert_eq!(eval(Head, &fields), read, "{value:?}");
        assert_eq!(eval(Other, &fields), write, "{value:?}");
        assert_eq!(eval(NoSelection, &fields), Proceed, "{value:?}");
    }
}

/// A comma inside the quotes is part of the tag (`etagc` includes it), not a list separator.
#[test]
fn commas_inside_a_tag_do_not_split_it() {
    let current = Validators {
        etag: Some(tag("\"a,b\"")),
        ..Validators::default()
    };
    let run = |value: &str| {
        evaluate_preconditions(
            Get,
            &headers(&[("if-none-match", value)]),
            Some(&current),
            None,
        )
    };
    assert_eq!(run("\"x\", \"a,b\""), NotModified);
    assert_eq!(run("\"a\", \"b\""), Proceed);
}

/// RFC 9110 section 5.3 paragraph 1: several lines of a list-based field are one list.
#[test]
fn repeated_tag_fields_are_one_list() {
    assert_eq!(
        get(&[("if-match", "\"v0\""), ("if-match", "\"v1\"")]),
        Proceed
    );
    assert_eq!(
        get(&[("if-match", "\"v1\""), ("if-match", "\"v0\"")]),
        Proceed
    );
    assert_eq!(
        get(&[("if-match", "\"v1\""), ("if-match", "junk")]),
        PreconditionFailed
    );
    assert_eq!(
        get(&[("if-none-match", "\"v0\""), ("if-none-match", "\"v1\"")]),
        NotModified
    );
    assert_eq!(
        get(&[("if-none-match", "\"v1\""), ("if-none-match", "\"v0\"")]),
        NotModified
    );
    // `*` is only the field value when it is the whole of it.
    assert_eq!(
        get(&[("if-match", "*"), ("if-match", "\"v1\"")]),
        PreconditionFailed
    );
    assert_eq!(
        get(&[("if-none-match", "*"), ("if-none-match", "*")]),
        Proceed
    );
    // A quoted tag does not continue on the next line.
    assert_eq!(
        get(&[("if-none-match", "\"v1"), ("if-none-match", "\"")]),
        Proceed
    );
}

/// RFC 9110 sections 13.1.3 and 13.1.4.
#[test]
fn date_fields() {
    for (value, since, unmodified) in [
        (EARLIER, Proceed, PreconditionFailed),
        (SAME, NotModified, Proceed),
        (LATER, NotModified, Proceed),
        // invalid: both are ignored
        ("", Proceed, Proceed),
        ("yesterday", Proceed, Proceed),
        ("Sun, 06 Nov 1994 08:49:37 UTC", Proceed, Proceed),
        ("Mon, 06 Nov 1994 08:49:37 GMT", Proceed, Proceed),
        (
            "Sun, 06 Nov 1994 08:49:37 GMT, Sun, 06 Nov 1994 08:49:37 GMT",
            Proceed,
            Proceed,
        ),
    ] {
        assert_eq!(get(&[("if-modified-since", value)]), since, "{value:?}");
        assert_eq!(
            eval(Head, &[("if-modified-since", value)]),
            since,
            "{value:?}"
        );
        assert_eq!(eval(Other, &[("if-modified-since", value)]), Proceed);
        for method in [Get, Head, Other] {
            assert_eq!(
                eval(method, &[("if-unmodified-since", value)]),
                unmodified,
                "{value:?}"
            );
        }
    }
}

/// RFC 9110 sections 13.1.3 and 13.1.4 paragraph 6: more than one line is ignored, even when the
/// lines agree.
#[test]
fn repeated_date_fields_are_ignored() {
    assert_eq!(
        get(&[("if-modified-since", SAME), ("if-modified-since", SAME)]),
        Proceed
    );
    assert_eq!(
        get(&[
            ("if-unmodified-since", EARLIER),
            ("if-unmodified-since", EARLIER)
        ]),
        Proceed
    );
}

#[test]
fn a_representation_without_validators() {
    let none = Validators::default();
    let run = |fields: &[(&str, &str)]| {
        evaluate_preconditions(Get, &headers(fields), Some(&none), Some(NOW))
    };
    assert_eq!(run(&[("if-match", "*")]), Proceed);
    assert_eq!(run(&[("if-match", "\"v1\"")]), PreconditionFailed);
    assert_eq!(run(&[("if-none-match", "\"v1\"")]), Proceed);
    assert_eq!(run(&[("if-none-match", "*")]), NotModified);
    // no modification date: both date fields MUST be ignored
    assert_eq!(run(&[("if-modified-since", LATER)]), Proceed);
    assert_eq!(run(&[("if-unmodified-since", EARLIER)]), Proceed);
    for value in ["\"v1\"", SAME] {
        assert_eq!(
            run(&[("range", "bytes=0-1"), ("if-range", value)]),
            ProceedIgnoringRange
        );
    }
}

/// `*` asks whether there is a current representation (sections 13.1.1 and 13.1.2).
#[test]
fn no_current_representation() {
    let run = |method, fields: &[(&str, &str)]| {
        evaluate_preconditions(method, &headers(fields), None, Some(NOW))
    };
    assert_eq!(run(Other, &[("if-match", "*")]), PreconditionFailed);
    assert_eq!(run(Other, &[("if-match", "\"v1\"")]), PreconditionFailed);
    assert_eq!(run(Other, &[("if-none-match", "*")]), Proceed);
    assert_eq!(run(Other, &[("if-none-match", "\"v1\"")]), Proceed);
    assert_eq!(run(Other, &[("if-unmodified-since", EARLIER)]), Proceed);
    assert_eq!(
        run(Get, &[("range", "bytes=0-1"), ("if-range", "\"v1\"")]),
        ProceedIgnoringRange
    );
}

/// RFC 9110 section 13.1.5.
#[test]
fn if_range() {
    for (value, holds) in [
        ("\"v1\"", true),
        (SAME, true),
        ("\"v0\"", false),
        ("W/\"v1\"", false),
        (LATER, false),
        (EARLIER, false),
        // the same instant, but not the `Last-Modified` field value
        ("Sunday, 06-Nov-94 08:49:37 GMT", false),
        ("Sun Nov  6 08:49:37 1994", false),
        ("*", false),
        ("v1", false),
        ("", false),
        ("\"v1\", \"v1\"", false),
        ("\"v1", false),
    ] {
        let want = if holds { Proceed } else { ProceedIgnoringRange };
        assert_eq!(
            get(&[("range", "bytes=0-1"), ("if-range", value)]),
            want,
            "{value:?}"
        );
        // Without Range it MUST be ignored; Range is only defined for GET.
        assert_eq!(get(&[("if-range", value)]), Proceed);
        for method in [Head, Other, NoSelection] {
            assert_eq!(
                eval(method, &[("range", "bytes=0-1"), ("if-range", value)]),
                Proceed
            );
        }
    }
    let twice = [
        ("range", "bytes=0-1"),
        ("if-range", "\"v1\""),
        ("if-range", "\"v1\""),
    ];
    assert_eq!(get(&twice), ProceedIgnoringRange);
}

/// RFC 9110 section 13.1.5 paragraph 10: a date that is not a strong validator is never true.
#[test]
fn if_range_date_needs_a_strong_modification_time() {
    let weak = Validators {
        last_modified_is_strong: false,
        ..strong()
    };
    let fields = headers(&[("range", "bytes=0-1"), ("if-range", SAME)]);
    assert_eq!(
        evaluate_preconditions(Get, &fields, Some(&weak), None),
        ProceedIgnoringRange
    );
    // Nor when there is no `Last-Modified` to match: unknown, or past what a date can write.
    for last_modified in [None, Some(u64::MAX)] {
        let current = Validators {
            last_modified,
            ..strong()
        };
        assert_eq!(
            evaluate_preconditions(Get, &fields, Some(&current), None),
            ProceedIgnoringRange
        );
    }
}

#[test]
fn field_names_and_surrounding_whitespace() {
    assert_eq!(get(&[("If-None-Match", " \t\"v1\"\t ")]), NotModified);
    assert_eq!(
        get(&[("IF-MODIFIED-SINCE", "  Sun, 06 Nov 1994 08:49:37 GMT ")]),
        NotModified
    );
    assert_eq!(get(&[("if-none-match", " * ")]), NotModified);
    // HTAB is whitespace too
    assert_eq!(get(&[("if-none-match", "\t*\t")]), NotModified);
    let tabbed = "\tSun, 06 Nov 1994 08:49:37 GMT\t";
    assert_eq!(get(&[("if-modified-since", tabbed)]), NotModified);
    assert_eq!(
        get(&[("Range", "bytes=0-1"), ("If-Range", " \"v0\"")]),
        ProceedIgnoringRange
    );
    assert_eq!(get(&[("x-if-none-match", "\"v1\"")]), Proceed);
}

#[test]
fn methods_convert() {
    assert_eq!(CondMethod::from(Method::Get), Get);
    assert_eq!(CondMethod::from(Method::Head), Head);
}

/// The request parser's own header list is the input.
#[test]
fn takes_a_parsed_request() {
    let head = b"GET /a HTTP/1.1\r\nHost: x\r\nIf-None-Match: W/\"v1\"\r\n\r\n";
    let req = httpkit::parse_head(head, &httpkit::Limits::default()).unwrap();
    assert_eq!(
        evaluate_preconditions(req.method.into(), &req.headers, Some(&strong()), None),
        NotModified
    );
}

// ---- HTTP-date -------------------------------------------------------------------------------

/// Whether `value` names exactly the instant `secs`, seen through the two date preconditions.
fn names(value: &str, secs: u64, now: Option<u64>) -> bool {
    let fields = headers(&[("if-modified-since", value)]);
    let at = |t: u64| {
        let current = Validators {
            last_modified: Some(t),
            ..Validators::default()
        };
        evaluate_preconditions(Get, &fields, Some(&current), now)
    };
    at(secs) == NotModified && at(secs + 1) == Proceed
}

/// Whether `value` is ignored as not being a date: neither precondition has any effect.
fn ignored(value: &str, now: Option<u64>) -> bool {
    [
        ("if-modified-since", u64::MIN),
        ("if-unmodified-since", u64::MAX),
    ]
    .iter()
    .all(|&(name, secs)| {
        let current = Validators {
            last_modified: Some(secs),
            ..Validators::default()
        };
        evaluate_preconditions(Get, &headers(&[(name, value)]), Some(&current), now) == Proceed
    })
}

/// RFC 9110 section 5.6.7 paragraph 7: a recipient MUST accept all three formats.
#[test]
fn all_three_date_formats() {
    for value in [
        "Sun, 06 Nov 1994 08:49:37 GMT",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
        "Sun Nov 06 08:49:37 1994",
    ] {
        assert!(names(value, MODIFIED, Some(NOW)), "{value:?}");
        assert!(names(value, MODIFIED, None), "{value:?}");
    }
    // Every day name in the long form, and a two-digit asctime day.
    for (i, day) in [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ]
    .iter()
    .enumerate()
    {
        let date = 7 + i; // Monday 7 December 2026
        let secs = 1_796_601_600 + 86_400 * i as u64 + 3_723;
        let long = format!("{day}, {date:02}-Dec-26 01:02:03 GMT");
        assert!(names(&long, secs, Some(NOW)), "{long}");
        let asc = format!("{} Dec {date:>2} 01:02:03 2026", &day[..3]);
        assert!(names(&asc, secs, Some(NOW)), "{asc}");
    }
}

#[test]
fn malformed_obsolete_dates_are_ignored() {
    for value in [
        // rfc850-date
        "Sun, 06-Nov-94 08:49:37 GMT",
        "Funday, 06-Nov-94 08:49:37 GMT",
        "Monday, 06-Nov-94 08:49:37 GMT",
        "sunday, 06-Nov-94 08:49:37 GMT",
        "Sunday; 06-Nov-94 08:49:37 GMT",
        "Sunday,_06-Nov-94 08:49:37 GMT",
        "Sunday, 06 Nov-94 08:49:37 GMT",
        "Sunday, 06-Nov 94 08:49:37 GMT",
        "Sunday, 06-Nov-94_08:49:37 GMT",
        "Sunday, 06-Nov-94 08-49:37 GMT",
        "Sunday, 06-Nov-94 08:49-37 GMT",
        "Sunday, 06-Nov-94 08:49:37 UTC",
        "Sunday, 06-Nov-94 08:49:37_GMT",
        "Sunday, 06-nov-94 08:49:37 GMT",
        "Sunday, 6-Nov-94 08:49:37 GMT",
        "Sunday, 06-Nov-1994 08:49:37 GMT",
        "Sunday, 06-Nov-x4 08:49:37 GMT",
        // ">" is 14 past "0": read as a digit, these would be 94 and 1994
        "Sunday, 06-Nov-8> 08:49:37 GMT",
        "Sun Nov  6 08:49:37 198>",
        "Sunday, 06-Nov-94 24:00:00 GMT",
        "Sunday, 06-Nov-94 23:59:60 GMT",
        "Sunday,",
        // asctime-date
        "Sun_Nov  6 08:49:37 1994",
        "Sun Nov_ 6 08:49:37 1994",
        "Sun Nov  6_08:49:37 1994",
        "Sun Nov  6 08:49:37_1994",
        "Sun Nov 6  08:49:37 1994",
        "Sun Nov  6 08:49:37 199x",
        "Mon Nov  6 08:49:37 1994",
        "Sun Nop  6 08:49:37 1994",
        "Sun Nov  6 08:49:37 1994 GMT",
        "Sun Nov  6 08:49:37 94",
        // not a date at all, with awkward lengths and non-ASCII text
        "é",
        "ééééééééééééé",
        "Sun Nov éé 08:49:37 1994",
    ] {
        assert!(ignored(value, Some(NOW)), "{value:?}");
    }
}

/// A valid date before 1970 is a date: everything was modified after it.
#[test]
fn dates_before_the_epoch() {
    for value in [
        "Wed, 31 Dec 1969 23:59:59 GMT",
        "Wednesday, 31-Dec-69 23:59:59 GMT",
        "Wed Dec 31 23:59:59 1969",
        "Mon, 01 Jan 1900 00:00:00 GMT",
        "Tue Jan  1 00:00:00 0999",
        "Sat, 01 Jan 0000 00:00:00 GMT",
    ] {
        // With a clock in 1999 the two-digit 69 is 1969.
        let now = Some(930_000_000);
        let current = Validators {
            last_modified: Some(0),
            ..Validators::default()
        };
        let run = |name: &str| {
            evaluate_preconditions(Get, &headers(&[(name, value)]), Some(&current), now)
        };
        assert_eq!(run("if-modified-since"), Proceed, "{value:?}");
        assert_eq!(run("if-unmodified-since"), PreconditionFailed, "{value:?}");
    }
    // Semantically invalid ones are still ignored.
    for value in [
        "Mon, 31 Feb 1969 00:00:00 GMT",
        "Thu, 31 Dec 1969 23:59:59 GMT",
        "Sat Feb 29 00:00:00 1969",
    ] {
        assert!(ignored(value, Some(NOW)), "{value:?}");
    }
    assert!(names("Thu, 01 Jan 1970 00:00:00 GMT", 0, None));
}

fn rfc850_of(secs: u64) -> String {
    let imf = format_http_date(secs).unwrap();
    let imf = std::str::from_utf8(&imf).unwrap();
    let day = match &imf[..3] {
        "Mon" => "Monday",
        "Tue" => "Tuesday",
        "Wed" => "Wednesday",
        "Thu" => "Thursday",
        "Fri" => "Friday",
        "Sat" => "Saturday",
        _ => "Sunday",
    };
    format!(
        "{day}, {}-{}-{} {} GMT",
        &imf[5..7],
        &imf[8..11],
        &imf[14..16],
        &imf[17..25]
    )
}

fn unix(imf: &str) -> u64 {
    httpkit::parse_http_date(imf.as_bytes()).unwrap()
}

/// RFC 9110 section 5.6.7 paragraph 18: a two-digit year more than 50 years ahead is in the past.
#[test]
fn two_digit_years() {
    let now = unix("Sun, 13 Dec 2026 12:00:00 GMT");
    for imf in [
        // exactly 50 years ahead is not "more than 50"
        "Sun, 13 Dec 2076 12:00:00 GMT",
        "Wed, 01 Jan 2076 00:00:00 GMT",
        // one second more is 1976
        "Mon, 13 Dec 1976 12:00:01 GMT",
        "Tue, 14 Dec 1976 00:00:00 GMT",
        "Fri, 31 Dec 1976 00:00:00 GMT",
        "Sat, 01 Jan 1977 00:00:00 GMT",
        "Wed, 01 Jan 2070 00:00:00 GMT",
        "Sat, 01 Jan 2000 00:00:00 GMT",
    ] {
        assert!(names(&rfc850_of(unix(imf)), unix(imf), Some(now)), "{imf}");
    }
    // Near the end of a century the near future is in the next one.
    let late = unix("Thu, 01 Jan 2099 00:00:00 GMT");
    for imf in [
        "Fri, 01 Jan 2100 00:00:00 GMT",
        "Sat, 01 Jan 2050 00:00:00 GMT",
        "Wed, 01 Jan 2149 00:00:00 GMT",
    ] {
        // 1 Jan 2149 is exactly 50 years after `late`.
        assert!(names(&rfc850_of(unix(imf)), unix(imf), Some(late)), "{imf}");
    }
    // Exactly 50 years behind the clock's year is 50 ahead, subject to the same month, day and
    // time test.
    let mid = unix("Sat, 01 Jun 2080 00:00:00 GMT");
    for imf in [
        "Sun, 01 Jan 2130 00:00:00 GMT",
        "Sun, 02 Jun 2030 00:00:00 GMT",
    ] {
        assert!(names(&rfc850_of(unix(imf)), unix(imf), Some(mid)), "{imf}");
    }
    // The month decides before the day does: 1 July is after 15 June.
    let june = unix("Sat, 15 Jun 2024 00:00:00 GMT");
    let past = unix("Mon, 01 Jul 1974 00:00:00 GMT");
    assert!(names(&rfc850_of(past), past, Some(june)));
    // With no clock, 70 is 1970 and 69 is 2069.
    for imf in [
        "Thu, 01 Jan 1970 00:00:00 GMT",
        "Fri, 31 Dec 1999 00:00:00 GMT",
        "Sat, 01 Jan 2000 00:00:00 GMT",
        "Tue, 01 Jan 2069 00:00:00 GMT",
    ] {
        assert!(names(&rfc850_of(unix(imf)), unix(imf), None), "{imf}");
        // a clock past year 9999 cannot be read, and counts as none
        assert!(
            names(&rfc850_of(unix(imf)), unix(imf), Some(u64::MAX)),
            "{imf}"
        );
    }
}

// ---- precedence ------------------------------------------------------------------------------

/// Hand-written rows for the order of RFC 9110 section 13.2.2 paragraph 3.
#[test]
fn precedence_rows() {
    let ok = ("if-match", "\"v1\"");
    let bad = ("if-match", "\"v0\"");
    let ius_ok = ("if-unmodified-since", LATER);
    let ius_bad = ("if-unmodified-since", EARLIER);
    let inm_hit = ("if-none-match", "\"v1\"");
    let inm_miss = ("if-none-match", "\"v0\"");
    let ims_old = ("if-modified-since", SAME);
    let ims_new = ("if-modified-since", EARLIER);
    let range = ("range", "bytes=0-1");
    let stale = ("if-range", "\"v0\"");
    for (fields, want) in [
        (vec![], Proceed),
        // step 1 decides before 3, 4 and 5
        (vec![bad, inm_hit], PreconditionFailed),
        (vec![bad, ims_old], PreconditionFailed),
        (vec![bad, range, stale], PreconditionFailed),
        // If-Match displaces If-Unmodified-Since, either way round
        (vec![ok, ius_bad], Proceed),
        (vec![bad, ius_ok], PreconditionFailed),
        (vec![("if-match", "junk"), ius_ok], PreconditionFailed),
        (vec![("if-match", "*"), ius_bad], Proceed),
        // step 2 decides before 3 and 4
        (vec![ius_bad, inm_hit], PreconditionFailed),
        (vec![ius_bad, ims_old], PreconditionFailed),
        // passing 1 or 2 continues to 3
        (vec![ok, inm_hit], NotModified),
        (vec![ius_ok, inm_hit], NotModified),
        (vec![ok, ims_old], NotModified),
        // If-None-Match displaces If-Modified-Since, either way round
        (vec![inm_miss, ims_old], Proceed),
        (vec![("if-none-match", "junk"), ims_old], Proceed),
        (vec![inm_hit, ims_new], NotModified),
        // 3 and 4 decide before 5
        (vec![inm_hit, range, stale], NotModified),
        (vec![ims_old, range, stale], NotModified),
        (vec![inm_miss, range, stale], ProceedIgnoringRange),
        (vec![ims_new, range, stale], ProceedIgnoringRange),
        (vec![ok, range, stale], ProceedIgnoringRange),
    ] {
        assert_eq!(get(&fields), want, "{fields:?}");
    }
}

/// Every combination of method, representation, and the state of each of the five precondition
/// fields and `Range`, against the steps of RFC 9110 section 13.2.2 paragraph 3 written out once
/// more. `None` is an absent field, `Some(None)` one that must be ignored.
#[test]
fn every_combination_of_the_precedence_steps() {
    type Field = Option<(&'static str, Option<bool>)>;
    const IM: [Field; 3] = [
        None,
        Some(("\"v1\"", Some(true))),
        Some(("\"v0\"", Some(false))),
    ];
    const IUS: [Field; 4] = [
        None,
        Some((SAME, Some(true))),
        Some((EARLIER, Some(false))),
        Some(("junk", None)),
    ];
    const INM: [Field; 3] = [
        None,
        Some(("\"v0\"", Some(true))),
        Some(("W/\"v1\"", Some(false))),
    ];
    const IMS: [Field; 4] = [
        None,
        Some((EARLIER, Some(true))),
        Some((SAME, Some(false))),
        Some(("junk", None)),
    ];
    const IR: [Field; 3] = [
        None,
        Some(("\"v1\"", Some(true))),
        Some(("\"v0\"", Some(false))),
    ];

    let mut rows = 0;
    let mut seen = [false; 4];
    for method in [Get, Head, Other, NoSelection] {
        for im in IM {
            for ius in IUS {
                for inm in INM {
                    for ims in IMS {
                        for ir in IR {
                            for range in [false, true] {
                                let mut fields = Vec::new();
                                for (name, field) in [
                                    ("if-range", ir),
                                    ("if-modified-since", ims),
                                    ("if-none-match", inm),
                                    ("if-unmodified-since", ius),
                                    ("if-match", im),
                                ] {
                                    if let Some((value, _)) = field {
                                        fields.push((name, value));
                                    }
                                }
                                if range {
                                    fields.push(("range", "bytes=0-1"));
                                }
                                let truth = |f: Field| f.and_then(|(_, t)| t);
                                let read = method == Get || method == Head;
                                let want = if method == NoSelection {
                                    Proceed
                                } else if truth(im) == Some(false)
                                    || (im.is_none() && truth(ius) == Some(false))
                                {
                                    PreconditionFailed
                                } else if truth(inm) == Some(false) {
                                    if read {
                                        NotModified
                                    } else {
                                        PreconditionFailed
                                    }
                                } else if read && inm.is_none() && truth(ims) == Some(false) {
                                    NotModified
                                } else if method == Get && range && truth(ir) == Some(false) {
                                    ProceedIgnoringRange
                                } else {
                                    Proceed
                                };
                                let got = eval(method, &fields);
                                assert_eq!(got, want, "{method:?} {fields:?}");
                                seen[got as usize] = true;
                                rows += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(rows, 4 * 3 * 4 * 3 * 4 * 3 * 2);
    assert_eq!(seen, [true; 4]);
}

// ---- hostile input ---------------------------------------------------------------------------

/// Huge lists are read once. A quadratic reading of these would take far longer than the bound,
/// which is generous on purpose: a debug build on a busy machine takes many times what it does alone.
#[test]
fn huge_and_hostile_tag_lists() {
    let started = Instant::now();
    let many = 200_000;
    let misses = "\"v0\", ".repeat(many);
    let empties = ",".repeat(1_000_000);
    let cases = [
        (format!("{misses}\"v1\""), NotModified),
        (format!("{misses}junk"), Proceed),
        (format!("\"v1\", {misses}"), NotModified),
        (format!("{empties}\"v1\""), NotModified),
        (format!("{}\"v1\"", " \t".repeat(500_000)), NotModified),
        (empties.clone(), Proceed),
        (format!("\"{}", "a".repeat(1_000_000)), Proceed),
        (format!("\"{}\"", "a".repeat(1_000_000)), Proceed),
        ("\"".repeat(1_000_000), Proceed),
        ("W/".repeat(500_000), Proceed),
    ];
    for (value, want) in &cases {
        assert_eq!(get(&[("if-none-match", value)]), *want);
    }
    let mut lines = vec![("if-none-match", "\"v0\""); 100_000];
    assert_eq!(get(&lines), Proceed);
    lines.push(("if-none-match", "\"v1\""));
    assert_eq!(get(&lines), NotModified);
    assert!(started.elapsed() < Duration::from_secs(120));
}
