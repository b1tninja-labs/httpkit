//! `resp.date`: the IMF-fixdate formatter and strict parser (RFC 9110 sections 5.6.7 and 6.6.1).
mod common;

use common::{SplitMix64, iterations};
use httpkit::{
    DateError, HTTP_DATE_LEN, MAX_HTTP_DATE_SECS, format_http_date, parse_http_date,
    write_http_date,
};

fn fmt(secs: u64) -> String {
    String::from_utf8(format_http_date(secs).unwrap().to_vec()).unwrap()
}

/// RFC 9110 section 5.6.7 paragraphs 4 and 11 and section 6.6.1 paragraph 4: the example values
/// of the RFC, and a table computed independently with Python's `datetime` (UTC).
#[test]
fn date_known_instants() {
    let table: &[(u64, &str)] = &[
        (784_111_777, "Sun, 06 Nov 1994 08:49:37 GMT"), // 5.6.7 paragraph 4
        (784_887_151, "Tue, 15 Nov 1994 08:12:31 GMT"), // 6.6.1 paragraph 4
        (0, "Thu, 01 Jan 1970 00:00:00 GMT"),
        (86_399, "Thu, 01 Jan 1970 23:59:59 GMT"),
        (86_400, "Fri, 02 Jan 1970 00:00:00 GMT"),
        (31_535_999, "Thu, 31 Dec 1970 23:59:59 GMT"),
        (31_536_000, "Fri, 01 Jan 1971 00:00:00 GMT"),
        (68_169_600, "Tue, 29 Feb 1972 00:00:00 GMT"),
        (68_256_000, "Wed, 01 Mar 1972 00:00:00 GMT"),
        (946_684_800, "Sat, 01 Jan 2000 00:00:00 GMT"),
        (951_782_399, "Mon, 28 Feb 2000 23:59:59 GMT"),
        (951_782_400, "Tue, 29 Feb 2000 00:00:00 GMT"), // 2000 is a leap year (divisible by 400)
        (951_868_799, "Tue, 29 Feb 2000 23:59:59 GMT"),
        (951_868_800, "Wed, 01 Mar 2000 00:00:00 GMT"),
        (1_078_012_800, "Sun, 29 Feb 2004 00:00:00 GMT"),
        (1_704_067_199, "Sun, 31 Dec 2023 23:59:59 GMT"), // last second of a year
        (1_704_067_200, "Mon, 01 Jan 2024 00:00:00 GMT"),
        (1_709_164_800, "Thu, 29 Feb 2024 00:00:00 GMT"),
        (2_147_483_647, "Tue, 19 Jan 2038 03:14:07 GMT"),
        (4_294_967_295, "Sun, 07 Feb 2106 06:28:15 GMT"),
        (4_102_444_800, "Fri, 01 Jan 2100 00:00:00 GMT"),
        (4_107_542_399, "Sun, 28 Feb 2100 23:59:59 GMT"), // 2100 is not a leap year ...
        (4_107_542_400, "Mon, 01 Mar 2100 00:00:00 GMT"), // ... so 28 Feb is followed by 1 Mar
        (7_258_118_399, "Tue, 31 Dec 2199 23:59:59 GMT"),
        (7_258_118_400, "Wed, 01 Jan 2200 00:00:00 GMT"),
        (10_418_803_200, "Wed, 28 Feb 2300 00:00:00 GMT"),
        (10_418_889_600, "Thu, 01 Mar 2300 00:00:00 GMT"), // 2300 is not a leap year
        (13_574_563_200, "Tue, 29 Feb 2400 00:00:00 GMT"), // 2400 is
        (253_402_214_400, "Fri, 31 Dec 9999 00:00:00 GMT"),
        (253_402_300_799, "Fri, 31 Dec 9999 23:59:59 GMT"),
    ];
    for &(secs, want) in table {
        assert_eq!(fmt(secs), want, "{secs}");
        assert_eq!(parse_http_date(want.as_bytes()), Ok(secs), "{want}");
    }
}

/// RFC 9110 section 5.6.7 paragraph 11: the grammar is fixed width, so every output is 29 octets
/// with the separators in fixed places and no additional whitespace (paragraph 17).
#[test]
fn date_output_is_fixed_length_with_fixed_separators() {
    let mut rng = SplitMix64(0xDA7E_0001);
    for _ in 0..iterations(20_000) {
        let s = rng.below(MAX_HTTP_DATE_SECS + 1);
        let b = format_http_date(s).unwrap();
        assert_eq!(b.len(), 29);
        assert_eq!(HTTP_DATE_LEN, 29);
        for (i, &c) in b.iter().enumerate() {
            match i {
                3 => assert_eq!(c, b','),
                4 | 7 | 11 | 16 | 25 => assert_eq!(c, b' '),
                19 | 22 => assert_eq!(c, b':'),
                5 | 6 | 12..=15 | 17 | 18 | 20 | 21 | 23 | 24 => assert!(c.is_ascii_digit()),
                _ => assert!(c.is_ascii_alphabetic(), "{i} in {b:?}"),
            }
        }
        assert_eq!(&b[26..], b"GMT");
    }
}

/// Every day from 1970-01-01 to 9999-12-31, formatted at midnight, must follow the previous day
/// the way a calendar does (own month table and leap rule here, independent of the crate), with
/// the weekday advancing by one.
#[test]
fn date_every_day_1970_to_9999_follows_the_calendar() {
    fn leap(y: u64) -> bool {
        y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let (mut y, mut m, mut d, mut wd) = (1970u64, 0usize, 1u64, 4usize);
    let mut secs = 0u64;
    loop {
        let want = format!("{}, {d:02} {} {y:04} 00:00:00 GMT", DAYS[wd], MONTHS[m]);
        assert_eq!(fmt(secs), want, "{secs}");
        if secs + 86_400 > MAX_HTTP_DATE_SECS {
            break;
        }
        let dim = match m {
            1 if leap(y) => 29,
            1 => 28,
            3 | 5 | 8 | 10 => 30,
            _ => 31,
        };
        if d == dim {
            d = 1;
            m += 1;
            if m == 12 {
                m = 0;
                y += 1;
            }
        } else {
            d += 1;
        }
        wd = (wd + 1) % 7;
        secs += 86_400;
    }
    assert_eq!((y, m, d), (9999, 11, 31));
    assert_eq!(fmt(secs + 86_399), "Fri, 31 Dec 9999 23:59:59 GMT");
}

/// RFC 9110 section 5.6.7 paragraph 11: `year = 4DIGIT`, so year 10000 has no spelling. Out-of-range
/// input is an error, never a wrong date.
#[test]
fn date_out_of_range_is_an_error() {
    assert_eq!(MAX_HTTP_DATE_SECS, 253_402_300_799);
    assert_eq!(
        format_http_date(MAX_HTTP_DATE_SECS + 1),
        Err(DateError::OutOfRange)
    );
    assert_eq!(format_http_date(u64::MAX), Err(DateError::OutOfRange));
    assert_eq!(
        format_http_date(253_402_300_800),
        Err(DateError::OutOfRange)
    );
    let mut v = b"keep".to_vec();
    assert_eq!(
        write_http_date(u64::MAX, &mut v),
        Err(DateError::OutOfRange)
    );
    assert_eq!(v, b"keep");
    write_http_date(0, &mut v).unwrap();
    assert_eq!(v, b"keepThu, 01 Jan 1970 00:00:00 GMT");
}

/// Round trip over seeded random timestamps. The seed is fixed so a failure replays;
/// `HTTPKIT_FUZZ_ITERATIONS` scales the loop.
#[test]
fn date_round_trip_seeded() {
    let mut rng = SplitMix64(0x5EED_DA7E_0000_0002);
    for i in 0..iterations(50_000) {
        // mix the full range with the range near the present
        let s = if i % 2 == 0 {
            rng.below(MAX_HTTP_DATE_SECS + 1)
        } else {
            rng.below(5_000_000_000)
        };
        let text = format_http_date(s).unwrap();
        assert_eq!(
            parse_http_date(&text),
            Ok(s),
            "seed 0x5EEDDA7E00000002 iteration {i}: {s}"
        );
    }
}

/// RFC 9110 section 5.6.7 paragraphs 11, 16 and 17: the strict parser takes the grammar's exact
/// spelling only (case sensitive, no extra whitespace), and not the obsolete forms of
/// paragraphs 13 to 15.
#[test]
fn date_parser_refuses_everything_but_the_preferred_format() {
    let ok = "Sun, 06 Nov 1994 08:49:37 GMT";
    assert_eq!(parse_http_date(ok.as_bytes()), Ok(784_111_777));
    let bad = [
        "Sunday, 06-Nov-94 08:49:37 GMT", // obsolete RFC 850 format
        "Sun Nov  6 08:49:37 1994",       // obsolete asctime format
        "sun, 06 Nov 1994 08:49:37 GMT",  // case
        "Sun, 06 nov 1994 08:49:37 GMT",  // case
        "Sun, 06 Nov 1994 08:49:37 gmt",  // case
        "Sun, 06 Nov 1994 08:49:37 UTC",  // zone
        "Sun, 06 Nov 1994 08:49:37 GMT ", // trailing whitespace
        " Sun, 06 Nov 1994 08:49:37 GMT", // leading whitespace
        "Sun,  06 Nov 1994 08:49:37 GMT", // doubled SP
        "Sun,06 Nov 1994 08:49:37 GMT",   // missing SP
        "Sun, 6 Nov 1994 08:49:37 GMT",   // one-digit day
        "Sun, 06 Nov 94 08:49:37 GMT",    // two-digit year
        "Sun, 06 Nov 1994 8:49:37 GMT",   // one-digit hour
        "Sun, 06 Nov 1994 08:49 GMT",     // no seconds
        "Sun, 06 Nov 1994 08-49-37 GMT",  // wrong separators
        "Sun; 06 Nov 1994 08:49:37 GMT",  // wrong separator
        "Sun, 06 Nov 1994\t08:49:37 GMT", // tab
        "Sun, 06 Nov 1994 08:49:37 GMT\r\n",
        "Sun, 0+ Nov 1994 08:49:37 GMT", // not a digit
        "Sun, 06 Nov 19+4 08:49:37 GMT",
        "Sun, 06 Nov 1994 0x:49:37 GMT",
        "Sun, 06 Nov 1994 08:4x:37 GMT",
        "Sun, 06 Nov 1994 08:49:3x GMT",
        "Fun, 06 Nov 1994 08:49:37 GMT", // not a day-name
        "Sun, 06 Nob 1994 08:49:37 GMT", // not a month
        "",
    ];
    for b in bad {
        assert_eq!(
            parse_http_date(b.as_bytes()),
            Err(DateError::Malformed),
            "{b:?}"
        );
    }
    assert_eq!(
        parse_http_date(b"Sun, 06 Nov 1994 08:49:37 GM\xff"),
        Err(DateError::Malformed)
    );
    // Same length, one octet of the exact spelling replaced: every separator and every fixed
    // letter must be checked, not just the length.
    for i in 0..HTTP_DATE_LEN {
        for r in [b'X', b'-', b'\t', 0u8] {
            let mut v = ok.as_bytes().to_vec();
            v[i] = r;
            assert_eq!(
                parse_http_date(&v),
                Err(DateError::Malformed),
                "octet {i} replaced by {r:#x}"
            );
        }
    }
    // a day or month field that is out of range while the date is before the epoch is still
    // malformed, not merely early
    for b in [
        "Thu, 00 Jan 1970 00:00:00 GMT",
        "Sun, 32 Jan 1960 00:00:00 GMT",
        "Sun, 00 Jan 1960 00:00:00 GMT",
    ] {
        assert_eq!(
            parse_http_date(b.as_bytes()),
            Err(DateError::Malformed),
            "{b:?}"
        );
    }
}

/// RFC 5322 section 3.3 paragraph 19 (the semantics 9110 section 5.6.7 paragraph 17 refers to):
/// the date must be semantically valid. The seconds field 60 of the grammar's `time-of-day`
/// (5.6.7 paragraph 11) has no Unix-epoch value and is refused.
#[test]
fn date_parser_refuses_impossible_and_inconsistent_dates() {
    for b in [
        "Mon, 06 Nov 1994 08:49:37 GMT", // 6 Nov 1994 was a Sunday
        "Sun, 06 Nov 1994 24:00:00 GMT",
        "Sun, 06 Nov 1994 08:60:37 GMT",
        "Sun, 06 Nov 1994 08:49:60 GMT", // leap second
        "Sun, 00 Nov 1994 08:49:37 GMT",
        "Sun, 32 Nov 1994 08:49:37 GMT",
        "Fri, 31 Nov 1994 08:49:37 GMT", // November has 30 days
        "Wed, 29 Feb 1995 00:00:00 GMT", // 1995 is not a leap year
        "Mon, 29 Feb 2100 00:00:00 GMT", // 2100 is not
        "Wed, 29 Feb 2300 00:00:00 GMT", // 2300 is not
        "Sun, 30 Feb 2000 00:00:00 GMT",
    ] {
        assert_eq!(
            parse_http_date(b.as_bytes()),
            Err(DateError::Malformed),
            "{b:?}"
        );
    }
    // leap days that exist
    assert_eq!(
        parse_http_date(b"Tue, 29 Feb 2000 00:00:00 GMT"),
        Ok(951_782_400)
    );
    assert_eq!(
        parse_http_date(b"Tue, 29 Feb 2400 00:00:00 GMT"),
        Ok(13_574_563_200)
    );
    // before the epoch: a well-formed value we cannot represent
    for b in [
        "Wed, 31 Dec 1969 23:59:59 GMT",
        "Sat, 01 Jan 0000 00:00:00 GMT",
    ] {
        assert_eq!(
            parse_http_date(b.as_bytes()),
            Err(DateError::OutOfRange),
            "{b:?}"
        );
    }
}
