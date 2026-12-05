//! `Date` header values: the preferred HTTP-date format (`IMF-fixdate`) from a caller-supplied
//! instant. The crate has no clock; the caller passes seconds since the Unix epoch.
//!
//! RFC 9110 section 6.6.1 paragraph 1: the `Date` field value is an HTTP-date as defined in
//! section 5.6.7. Section 5.6.7 paragraph 7: a sender MUST generate IMF-fixdate. Paragraph 11 gives
//! the grammar, which is fixed-length: `Sun, 06 Nov 1994 08:49:37 GMT`, 29 octets. Paragraph 16:
//! HTTP-date is case sensitive. Paragraph 17: a sender MUST NOT generate additional whitespace.
//!
//! The calendar arithmetic is the proleptic-Gregorian civil-from-days algorithm (no table of
//! leap years, no loop over years), so it holds for every day from 1970-01-01 to 9999-12-31.

use core::fmt;

/// The length of an IMF-fixdate: RFC 9110 section 5.6.7 paragraph 11 (`day-name "," SP date1 SP
/// time-of-day SP GMT`, every part fixed width).
pub const HTTP_DATE_LEN: usize = 29;

/// The last instant an IMF-fixdate can name: 9999-12-31T23:59:59Z. The grammar's `year` is
/// `4DIGIT` (RFC 9110 section 5.6.7 paragraph 11), so year 10000 cannot be written.
pub const MAX_HTTP_DATE_SECS: u64 = 253_402_300_799;

/// Why a date was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateError {
    /// The instant is after 9999-12-31T23:59:59Z, or (when parsing) before 1970-01-01T00:00:00Z.
    OutOfRange,
    /// The text is not an IMF-fixdate, or is not semantically valid.
    Malformed,
}

impl fmt::Display for DateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange => f.write_str("instant outside 1970-01-01 to 9999-12-31"),
            Self::Malformed => f.write_str("not an IMF-fixdate"),
        }
    }
}

impl core::error::Error for DateError {}

/// `day-name`, Sunday first (RFC 9110 section 5.6.7 paragraph 11).
const DAY_NAMES: [&[u8; 3]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];

/// `month` (RFC 9110 section 5.6.7 paragraph 11).
const MONTH_NAMES: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

/// Days since 1970-01-01 to (year, month 1..=12, day 1..=31), proleptic Gregorian.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468; // shift the epoch to 0000-03-01
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153; // month, March = 0
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

/// (year, month 1..=12, day 1..=31) to days since 1970-01-01. No range check on `d`.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn put2(out: &mut [u8], v: u64) {
    out[0] = b'0' + u8::try_from(v / 10).unwrap_or(0);
    out[1] = b'0' + u8::try_from(v % 10).unwrap_or(0);
}

/// Formats `unix_secs` (seconds since 1970-01-01T00:00:00Z) as an IMF-fixdate.
///
/// # Errors
///
/// [`DateError::OutOfRange`] when `unix_secs` exceeds [`MAX_HTTP_DATE_SECS`]; no wrong date is
/// ever produced.
pub fn format_http_date(unix_secs: u64) -> Result<[u8; HTTP_DATE_LEN], DateError> {
    if unix_secs > MAX_HTTP_DATE_SECS {
        return Err(DateError::OutOfRange);
    }
    let days = unix_secs / 86_400;
    let rem = unix_secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    // 1970-01-01 was a Thursday; with Sunday = 0 that is index 4.
    let wd = usize::try_from((days + 4) % 7).unwrap_or(0);
    let mut o = [b' '; HTTP_DATE_LEN];
    o[0..3].copy_from_slice(DAY_NAMES[wd]);
    o[3] = b',';
    put2(&mut o[5..7], d);
    let mi = usize::try_from(m - 1).unwrap_or(0);
    o[8..11].copy_from_slice(MONTH_NAMES[mi]);
    put2(&mut o[12..14], y / 100);
    put2(&mut o[14..16], y % 100);
    put2(&mut o[17..19], rem / 3600);
    o[19] = b':';
    put2(&mut o[20..22], rem % 3600 / 60);
    o[22] = b':';
    put2(&mut o[23..25], rem % 60);
    o[26..29].copy_from_slice(b"GMT");
    Ok(o)
}

/// Appends the IMF-fixdate for `unix_secs` to `out`.
///
/// # Errors
///
/// As [`format_http_date`]; `out` is untouched on error.
pub fn write_http_date(unix_secs: u64, out: &mut Vec<u8>) -> Result<(), DateError> {
    out.extend_from_slice(&format_http_date(unix_secs)?);
    Ok(())
}

fn digits(b: &[u8]) -> Option<i64> {
    let mut v = 0i64;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + i64::from(c - b'0');
    }
    Some(v)
}

/// Parses the preferred format only, strictly, and returns seconds since the Unix epoch.
///
/// The obsolete formats of RFC 9110 section 5.6.7 paragraphs 13 to 15 are not accepted, so this is
/// not the recipient of paragraph 7 ("MUST accept all three"); it is for values this crate or a
/// peer generated in the preferred format. Case is exact (paragraph 16) and no extra whitespace is
/// allowed. Beyond the grammar, the value must be semantically valid as RFC 5322 section 3.3
/// paragraph 19 requires (paragraph 17 of 5.6.7 gives the semantics of those parts): the day of
/// month must exist in that month and year, and the day name must be the day the date implies.
/// A seconds field of `60` (a leap second, allowed by the grammar) is refused, because no
/// Unix-epoch count names it.
///
/// # Errors
///
/// [`DateError::Malformed`] for anything that is not such a value; [`DateError::OutOfRange`] for a
/// well-formed value before 1970-01-01T00:00:00Z.
pub fn parse_http_date(text: &[u8]) -> Result<u64, DateError> {
    let b = text;
    if b.len() != HTTP_DATE_LEN
        || b[3] != b','
        || b[4] != b' '
        || b[7] != b' '
        || b[11] != b' '
        || b[16] != b' '
        || b[19] != b':'
        || b[22] != b':'
        || b[25] != b' '
        || &b[26..29] != b"GMT"
    {
        return Err(DateError::Malformed);
    }
    let name = |tbl: &[&[u8; 3]], s: &[u8]| tbl.iter().position(|n| n.as_slice() == s);
    let wd = name(&DAY_NAMES, &b[0..3]).ok_or(DateError::Malformed)?;
    let mon = name(&MONTH_NAMES, &b[8..11]).ok_or(DateError::Malformed)?;
    let num = |r: core::ops::Range<usize>| digits(&b[r]).ok_or(DateError::Malformed);
    let (day, year) = (num(5..7)?, num(12..16)?);
    let (hh, mm, ss) = (num(17..19)?, num(20..22)?, num(23..25)?);
    if hh > 23 || mm > 59 || ss > 59 {
        return Err(DateError::Malformed);
    }
    let mon = i64::try_from(mon).map_err(|_| DateError::Malformed)? + 1;
    if !(1..=31).contains(&day) {
        return Err(DateError::Malformed);
    }
    let days = days_from_civil(year, mon, day);
    let Ok(days) = u64::try_from(days) else {
        return Err(DateError::OutOfRange); // before 1970-01-01
    };
    // Day of month must exist: converting back must give the same date.
    let (cy, cm, cd) = civil_from_days(days);
    let back = (i64::try_from(cy), i64::try_from(cm), i64::try_from(cd));
    if back != (Ok(year), Ok(mon), Ok(day)) {
        return Err(DateError::Malformed);
    }
    if usize::try_from((days + 4) % 7).ok() != Some(wd) {
        return Err(DateError::Malformed);
    }
    let h = u64::try_from(hh * 3600 + mm * 60 + ss).map_err(|_| DateError::Malformed)?;
    Ok(days * 86_400 + h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip_over_every_day() {
        // every day 1970-01-01 .. 9999-12-31: the two conversions are inverses
        let last = MAX_HTTP_DATE_SECS / 86_400;
        for days in 0..=last {
            let (y, m, d) = civil_from_days(days);
            let back = days_from_civil(
                i64::try_from(y).unwrap(),
                i64::try_from(m).unwrap(),
                i64::try_from(d).unwrap(),
            );
            assert_eq!(u64::try_from(back).unwrap(), days);
        }
    }
}
