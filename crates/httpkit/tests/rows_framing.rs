//! `smug.te-obfuscation`: every variant the row lists, under both body policies.
mod rows_common;

use httpkit::Config;
use rows_common::{files, get, policies, run_with};

/// Statuses of the responses to a request with `fields` followed by a zero chunk and a second
/// request, and whether the connection closed.
fn answer(fields: &str, drain: bool) -> (Vec<u16>, bool) {
    let mut input = get("/a.txt", fields);
    input.extend_from_slice(b"0\r\n\r\n");
    input.extend_from_slice(&get("/missing", ""));
    let [refuse, drained] = policies();
    let policy = if drain { drained } else { refuse };
    let (out, closed) = run_with(files(), Config::default(), policy, &input);
    let text = String::from_utf8_lossy(&out).into_owned();
    let statuses = text
        .match_indices("HTTP/1.1 ")
        .map(|(i, _)| text[i + 9..i + 12].parse().unwrap())
        .collect();
    (statuses, closed)
}

#[test]
fn smug_te_obfuscation_every_listed_variant_has_one_answer() {
    // `Ok`: the grammar accepts it and it means "chunked". Otherwise the status it gets.
    let cases: &[(&str, Result<(), u16>)] = &[
        // Mixed case in the name and in the coding.
        ("tRANSFER-eNCODING: chunked\r\n", Ok(())),
        ("Transfer-Encoding: CHUNKED\r\n", Ok(())),
        // Leading and trailing whitespace, a tab.
        ("Transfer-Encoding:    chunked   \r\n", Ok(())),
        ("Transfer-Encoding:\tchunked\t\r\n", Ok(())),
        ("Transfer-Encoding:chunked\r\n", Ok(())),
        // Empty members and a leading comma.
        ("Transfer-Encoding: , chunked\r\n", Ok(())),
        ("Transfer-Encoding: chunked,\r\n", Ok(())),
        ("Transfer-Encoding: ,, chunked ,,\r\n", Ok(())),
        // Split across two lines.
        (
            "Transfer-Encoding:\r\nTransfer-Encoding: chunked\r\n",
            Ok(()),
        ),
        (
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n",
            Err(501),
        ),
        (
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: gzip\r\n",
            Err(400),
        ),
        (
            "Transfer-Encoding: chunk\r\nTransfer-Encoding: ed\r\n",
            Err(400),
        ),
        // An extra token, another name, a parameter.
        ("Transfer-Encoding: chunked foo\r\n", Err(400)),
        ("Transfer-Encoding: chunked, foo\r\n", Err(400)),
        ("Transfer-Encoding: xchunked\r\n", Err(400)),
        ("Transfer-Encoding: chunkedx\r\n", Err(400)),
        ("Transfer-Encoding: chunked;q=1\r\n", Err(400)),
        ("Transfer-Encoding: chunked;\r\n", Err(400)),
        ("Transfer-Encoding: \"chunked\"\r\n", Err(400)),
        // Nothing at all: not the same as no Transfer-Encoding.
        ("Transfer-Encoding:\r\n", Err(400)),
        ("Transfer-Encoding: , ,\r\n", Err(400)),
        // NUL, CR, LF and other bytes.
        ("Transfer-Encoding: chunked\0\r\n", Err(400)),
        ("Transfer-Encoding: \0chunked\r\n", Err(400)),
        ("Transfer-Encoding: chunked\r\r\n", Err(400)),
        ("Transfer-Encoding: chu\rnked\r\n", Err(400)),
        ("Transfer-Encoding: chunked\n\r\n", Err(400)),
        ("Transfer-Encoding: chunked\u{b}\r\n", Err(400)),
    ];
    for &(fields, want) in cases {
        match want {
            Ok(()) => {
                // Not served without a body policy; framed and served with one.
                assert_eq!(answer(fields, false), (vec![501], true), "{fields:?}");
                assert_eq!(answer(fields, true), (vec![200, 404], false), "{fields:?}");
            }
            Err(status) => {
                for drain in [false, true] {
                    assert_eq!(answer(fields, drain), (vec![status], true), "{fields:?}");
                }
            }
        }
    }
}

#[test]
#[ignore = "smug.te-obfuscation: needs request.rs and body.rs, members before chunked are not checked"]
fn smug_te_obfuscation_a_member_outside_the_grammar_is_400() {
    for fields in [
        "Transfer-Encoding: gzip x, chunked\r\n",
        "Transfer-Encoding: \"gzip\", chunked\r\n",
        "Transfer-Encoding: gzip;, chunked\r\n",
        "Transfer-Encoding: gzip;level, chunked\r\n",
        "Transfer-Encoding: ;level=1, chunked\r\n",
        "Transfer-Encoding: =, chunked\r\n",
    ] {
        for drain in [false, true] {
            assert_eq!(answer(fields, drain), (vec![400], true), "{fields:?}");
        }
    }
}
