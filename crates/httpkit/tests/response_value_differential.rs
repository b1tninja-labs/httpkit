//! The header-value check of `encode_head`, through the public path, against a copy of the check
//! as it stood in `response.rs` before it called the shared `message::is_field_text_ascii`. Every
//! one of the 128 ASCII octets alone and in the middle of a value, non-ASCII characters (a `&str`
//! cannot hold a lone octet from 0x80 up, so those go in as the characters U+0080 to U+00FF),
//! the empty value and long values with one bad octet at the front, middle and end.
//!
//! The copy below is meant to stay as it was. If the byte class is changed on purpose, change it
//! here in the same commit and say why.
#![allow(missing_docs)]

use httpkit::{Status, encode_head};

/// response.rs, the value check before the move.
fn old_value_ok(v: &str) -> bool {
    v.bytes().all(|b| b == b'\t' || (0x20..0x7f).contains(&b))
}

fn check(value: &str) {
    let got = encode_head(Status::Ok, &[("X-A", value)]).is_ok();
    assert_eq!(got, old_value_ok(value), "{value:?}");
}

#[test]
fn value_check_matches_the_old_one_for_every_octet() {
    for b in 0..=0xFFu32 {
        let c = char::from_u32(b).unwrap();
        let s = c.to_string();
        check(&s);
        check(&format!("a{c}"));
        check(&format!("{c}a"));
        check(&format!("a{c}z"));
        check(&s.repeat(3));
    }
}

#[test]
fn value_check_matches_the_old_one_for_empty_and_long_values() {
    check("");
    for len in [63, 64, 65, 255, 256, 257, 1000, 70_000] {
        let good = "x".repeat(len);
        check(&good);
        for bad in [
            '\0',
            '\r',
            '\n',
            '\u{7f}',
            '\u{80}',
            '\u{e9}',
            '\u{1f600}',
            '\t',
            ' ',
            '~',
        ] {
            let half = len / 2;
            check(&format!("{bad}{good}"));
            check(&format!("{}{bad}{}", &good[..half], &good[half..]));
            check(&format!("{good}{bad}"));
        }
    }
}
