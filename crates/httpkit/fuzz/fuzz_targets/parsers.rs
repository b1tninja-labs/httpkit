//! The parsers that take a whole value.
//!
//! Beyond not panicking: what is accepted stays within the limits and the sandbox, a head is not
//! accepted short of its end, a date and an entity tag read back as themselves, and a range lies
//! inside the representation.
#![no_main]

mod common;

use httpkit::sandbox::{PathProfile, sanitize_path_with};
use httpkit::{
    CondMethod, EntityTag, RangeOutcome, Validators, evaluate_preconditions, evaluate_range,
    format_http_date, parse_head, parse_http_date, request::parse_authority,
};
use libfuzzer_sys::fuzz_target;

fn head(data: &[u8], small: bool) {
    let limits = common::head_limits(small);
    let Ok(request) = parse_head(data, &limits) else {
        return;
    };
    assert!(data.len() <= limits.max_head);
    assert!(data.ends_with(b"\r\n\r\n"));
    assert!(parse_head(&data[..data.len() - 1], &limits).is_err());
    assert!(request.headers.len() <= limits.max_headers);
    assert!(request.path.starts_with('/'));
    let visible = |s: &str| s.bytes().all(|b| b.is_ascii_graphic());
    assert!(visible(&request.path) && request.query.as_deref().is_none_or(visible));
    for (name, value) in &request.headers {
        assert!(!name.is_empty() && visible(name));
        assert!(!value.contains(['\r', '\n', '\0']));
        assert_eq!(value.trim_matches([' ', '\t']), value);
    }
}

fn path(text: &str) {
    for profile in [PathProfile::Portable, PathProfile::Posix] {
        let Ok(path) = sanitize_path_with(text, profile) else {
            continue;
        };
        for s in path.segments() {
            assert!(!s.is_empty() && s != "." && s != "..");
            assert!(s.is_ascii() && !s.contains(['/', '\0']));
            if profile == PathProfile::Portable {
                assert!(!s.contains(['\\', ':', '<', '>', '"', '|', '?', '*']));
                assert!(!s.bytes().any(|b| b.is_ascii_control()));
                assert!(!s.ends_with(['.', ' ']) && !s.starts_with(' '));
            }
        }
    }
}

/// Lines of the text as fields, `name:value`.
fn preconditions(text: &str) {
    let headers: Vec<(String, String)> = text
        .split('\n')
        .filter_map(|l| l.split_once(':'))
        .take(16)
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect();
    let current = Validators {
        etag: EntityTag::parse("\"a\""),
        last_modified: Some(784_111_777),
        last_modified_is_strong: text.len() % 2 == 0,
    };
    for method in [
        CondMethod::Get,
        CondMethod::Head,
        CondMethod::Other,
        CondMethod::NoSelection,
    ] {
        let _ = evaluate_preconditions(method, &headers, Some(&current), Some(800_000_000));
        let _ = evaluate_preconditions(method, &headers, None, None);
    }
}

fuzz_target!(|data: &[u8]| {
    head(data, false);
    head(data, true);
    if let Ok(secs) = parse_http_date(data) {
        let written = format_http_date(secs).expect("a parsed date can be written");
        assert_eq!(parse_http_date(&written), Ok(secs));
    }
    if let Some(bytes) = data.get(..8) {
        let secs = u64::from_le_bytes(bytes.try_into().expect("eight"));
        match format_http_date(secs) {
            Ok(written) => assert_eq!(parse_http_date(&written), Ok(secs)),
            Err(_) => assert!(secs > httpkit::MAX_HTTP_DATE_SECS),
        }
    }
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    path(text);
    preconditions(text);
    let _ = parse_authority(text);
    for len in [0, 1, 1000, u64::MAX] {
        if let RangeOutcome::Partial { start, end } = evaluate_range(Some(text), len) {
            assert!(start <= end && end < len);
        }
    }
    if let Some(tag) = EntityTag::parse(text) {
        let weak = if tag.is_weak() { "W/" } else { "" };
        assert_eq!(format!("{weak}\"{}\"", tag.opaque()), text);
    }
});
