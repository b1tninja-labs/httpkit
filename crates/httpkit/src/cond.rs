//! Conditional requests (RFC 9110 section 13): a pure evaluation of the precondition fields
//! against the validators of the selected representation. Nothing here reads a clock or a file.
//!
//! [`evaluate_preconditions`] applies the order of RFC 9110 section 13.2.2 paragraph 3 and says
//! whether to go on, to go on without `Range`, to answer 304 or to answer 412.
//!
//! **The caller decides whether to call it.** Section 13.2.1 paragraph 1: preconditions are
//! evaluated after the normal request checks, and a server MUST ignore all of them if the response
//! without them would be neither 2xx nor 412 (a 404 or a redirect stays what it is). `Range` is
//! evaluated afterwards, and only if the outcome is [`CondOutcome::Proceed`] (section 14.2
//! paragraph 9).
//!
//! What this does where the RFC leaves a choice or does not say:
//!
//! * A failed `If-Match` or `If-Unmodified-Since` is always 412. Sections 13.1.1 paragraph 10 and
//!   13.1.4 paragraph 13 allow a 2xx when a change appears to have been applied already; this
//!   module cannot know that.
//! * An `If-Match` or `If-None-Match` that is neither `*` nor a list of entity tags (`*` mixed with
//!   tags included: section 13.1.1 paragraph 14, section 13.1.2 paragraph 13) falls to step 3 of
//!   the evaluation in section 13.1.1 paragraph 9 (the condition is false) and section 13.1.2
//!   paragraph 10 (the condition is true). One bad member spoils the whole field. The field still
//!   counts as present, so it still displaces the date field it takes precedence over.
//! * A repeated `If-Match` or `If-None-Match` is one list (section 5.3 paragraph 1). Each line has
//!   to be a list on its own, so a quoted tag cannot be split across two lines.
//! * A repeated `If-Modified-Since` or `If-Unmodified-Since` is ignored (section 13.1.3 paragraph
//!   6, section 13.1.4 paragraph 6). A repeated or malformed `If-Range` makes the condition false,
//!   so `Range` is ignored (section 13.1.5 paragraph 13; section 14.2 paragraph 3 lets a server
//!   ignore `Range` at any time).
//!
//! Entity-tag lists are read in one pass without allocating, so the work is linear in the size of
//! the fields however many members or empty elements they hold (section 5.6.1.2 paragraph 1).
//!
//! RFC 9110 has no verified or open erratum on sections 5.6.7, 8.8, 13 or 14.2 (checked
//! 2026-12-13).

use crate::date::{DateError, format_http_date, parse_http_date};
use crate::octets;

/// What the request method does with the selected representation, which is all that section 13
/// asks about a method. [`crate::Method`] converts into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondMethod {
    /// `GET`.
    Get,
    /// `HEAD`.
    Head,
    /// Any other method that selects or modifies a representation, such as `PUT` or `DELETE`.
    Other,
    /// A method that does neither, such as `CONNECT`, `OPTIONS` or `TRACE`: preconditions MUST be
    /// ignored (RFC 9110 section 13.2.1 paragraph 2).
    NoSelection,
}

impl From<crate::request::Method> for CondMethod {
    fn from(method: crate::request::Method) -> Self {
        match method {
            crate::request::Method::Get => Self::Get,
            crate::request::Method::Head => Self::Head,
        }
    }
}

/// What the preconditions say to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondOutcome {
    /// Perform the method as if there were no preconditions; `Range`, if any, applies.
    Proceed,
    /// Perform the method but ignore `Range`: `If-Range` was false.
    ProceedIgnoringRange,
    /// Answer 304 (RFC 9110 section 15.4.5). Only for `GET` and `HEAD`.
    NotModified,
    /// Answer 412 (RFC 9110 section 15.5.13).
    PreconditionFailed,
}

/// `etagc` of RFC 9110 section 8.8.3 paragraph 2: `!`, `#` to `~`, and `obs-text`.
fn is_etagc(b: u8) -> bool {
    b == 0x21 || (0x23..=0x7e).contains(&b) || b >= 0x80
}

/// An entity tag, `[ "W/" ] DQUOTE *etagc DQUOTE` (RFC 9110 section 8.8.3 paragraph 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityTag<'a> {
    weak: bool,
    opaque: &'a str,
}

/// Reads one entity tag at the front of `text`; returns it and what follows.
fn take_tag(text: &str) -> Option<(EntityTag<'_>, &str)> {
    // `W/` is case-sensitive (section 8.8.3 paragraphs 2 and 7).
    let (weak, rest) = match text.strip_prefix("W/") {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let rest = rest.strip_prefix('"')?;
    let end = rest.bytes().position(|b| !is_etagc(b))?;
    let (opaque, tail) = rest.split_at_checked(end)?;
    let tail = tail.strip_prefix('"')?;
    Some((EntityTag { weak, opaque }, tail))
}

impl<'a> EntityTag<'a> {
    /// Parses exactly one entity tag, with nothing before or after it. Backslashes are ordinary
    /// characters (section 8.8.3 paragraph 3).
    #[must_use]
    pub fn parse(text: &'a str) -> Option<Self> {
        match take_tag(text) {
            Some((tag, "")) => Some(tag),
            _ => None,
        }
    }

    /// Whether the tag is marked `W/`.
    #[must_use]
    pub fn is_weak(&self) -> bool {
        self.weak
    }

    /// The characters between the quotes.
    #[must_use]
    pub fn opaque(&self) -> &'a str {
        self.opaque
    }

    /// Strong comparison: neither tag is weak and the opaque tags are the same (section 8.8.3.2
    /// paragraph 2).
    #[must_use]
    pub fn strong_eq(&self, other: &EntityTag<'_>) -> bool {
        !self.weak && !other.weak && self.opaque == other.opaque
    }

    /// Weak comparison: the opaque tags are the same, however either is marked (section 8.8.3.2
    /// paragraph 2).
    #[must_use]
    pub fn weak_eq(&self, other: &EntityTag<'_>) -> bool {
        self.opaque == other.opaque
    }
}

/// A **weak** entity tag made from a file's length and modification time, `W/"<len>-<mtime>"` in
/// hexadecimal.
///
/// It is weak because neither number has to change when the content does (two writes in the same
/// second that keep the length), and a tag that is not strong MUST be marked `W/` (RFC 9110
/// section 8.8.3 paragraph 7). So it works for `If-None-Match` but never satisfies `If-Match` or
/// `If-Range`, which compare strongly (sections 13.1.1 paragraph 2 and 13.1.5 paragraph 12).
#[must_use]
pub fn weak_etag(len: u64, mtime: u64) -> String {
    format!("W/\"{len:x}-{mtime:x}\"")
}

/// The validators of the selected representation (RFC 9110 section 8.8). They must be the values
/// the server sends in `ETag` and `Last-Modified`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Validators<'a> {
    /// The entity tag, if the representation has one.
    pub etag: Option<EntityTag<'a>>,
    /// The modification time in seconds since the Unix epoch, if known.
    pub last_modified: Option<u64>,
    /// Set this only if the server reliably knows that the representation did not change twice
    /// during the second `last_modified` names (RFC 9110 section 8.8.2.2 paragraphs 1 and 2).
    /// Without it an `If-Range` date is never true (section 13.1.5 paragraph 10).
    pub last_modified_is_strong: bool,
}

/// What an `If-Match` or `If-None-Match` field holds.
enum TagField {
    /// The whole field value is `*`.
    Any,
    /// A list of entity tags, and whether one of them matched.
    List { matched: bool },
    /// Neither of those.
    Invalid,
}

/// The values of every line of the field `name`, in order, without surrounding whitespace
/// (RFC 9110 section 5.5 paragraph 3).
fn lines<'h>(headers: &'h [(String, String)], name: &'h str) -> impl Iterator<Item = &'h str> {
    headers
        .iter()
        .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim_matches([' ', '\t']))
}

/// The lines of a singleton field.
enum Single<'h> {
    Absent,
    One(&'h str),
    Repeated,
}

fn singleton<'h>(headers: &'h [(String, String)], name: &'h str) -> Single<'h> {
    let mut all = lines(headers, name);
    match (all.next(), all.next()) {
        (None, _) => Single::Absent,
        (Some(value), None) => Single::One(value),
        (Some(_), Some(_)) => Single::Repeated,
    }
}

/// Reads one line of `#entity-tag`, as a recipient must: empty elements are skipped (RFC 9110
/// section 5.6.1.2 paragraph 2). Returns whether any tag satisfied `is_hit`, or `None` if the line
/// is not such a list. A comma inside quotes belongs to the tag.
fn scan_list(mut rest: &str, is_hit: &impl Fn(&EntityTag<'_>) -> bool) -> Option<bool> {
    let mut matched = false;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        if rest.is_empty() {
            return Some(matched);
        }
        let (tag, tail) = take_tag(rest)?;
        matched |= is_hit(&tag);
        rest = tail.trim_start_matches([' ', '\t']);
        if !(rest.is_empty() || rest.starts_with(',')) {
            return None;
        }
    }
}

/// The field `name` over all its lines, or `None` if the request has none.
fn tag_field(
    headers: &[(String, String)],
    name: &str,
    is_hit: impl Fn(&EntityTag<'_>) -> bool,
) -> Option<TagField> {
    let mut all = lines(headers, name).peekable();
    let first = all.next()?;
    if first == "*" && all.peek().is_none() {
        return Some(TagField::Any);
    }
    let mut matched = false;
    for line in core::iter::once(first).chain(all) {
        match scan_list(line, &is_hit) {
            Some(m) => matched |= m,
            None => return Some(TagField::Invalid),
        }
    }
    Some(TagField::List { matched })
}

/// An instant named by an HTTP-date. The derived order puts everything before 1970, which a
/// Unix-seconds validator cannot name, ahead of every validator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DateValue {
    BeforeEpoch,
    At(u64),
}

/// An IMF-fixdate, extended to years before 1970: the Gregorian calendar, weekdays included,
/// repeats every 400 years, so such a date is checked by checking the same day 2000 years later,
/// which is after 1970 for every four-digit year.
fn imf_date(text: &[u8]) -> Option<DateValue> {
    match parse_http_date(text) {
        Ok(secs) => Some(DateValue::At(secs)),
        Err(DateError::Malformed) => None,
        Err(DateError::OutOfRange) => {
            let year = decimal(text.get(12..16)?)?;
            let mut later = text.to_vec();
            let shifted = format!("{:04}", year.saturating_add(2000));
            octets::copy(later.get_mut(12..16)?, shifted.as_bytes());
            parse_http_date(&later).ok()?;
            Some(DateValue::BeforeEpoch)
        }
    }
}

fn decimal(digits: &[u8]) -> Option<u64> {
    digits.iter().try_fold(0u64, |v, b| {
        b.is_ascii_digit().then(|| {
            v.saturating_mul(10)
                .saturating_add(u64::from(b.wrapping_sub(b'0')))
        })
    })
}

/// Puts the parts of an obsolete format into an IMF-fixdate, which then validates them all.
fn assemble(
    day_name: &[u8],
    day: [u8; 2],
    month: &[u8],
    year: u64,
    time: &[u8],
) -> Option<DateValue> {
    let year = format!("{year:04}");
    let parts: [&[u8]; 11] = [
        day_name,
        b", ",
        &day,
        b" ",
        month,
        b" ",
        year.as_bytes(),
        b" ",
        time,
        b" ",
        b"GMT",
    ];
    imf_date(&parts.concat())
}

/// The full year for the two digits of an rfc850-date: the latest one that is not more than 50
/// years after `now` (RFC 9110 section 5.6.7 paragraph 18). `month_day_time` orders instants within
/// a year. With no clock, `70` to `99` are read as 19xx and `00` to `69` as 20xx.
fn full_year(short: u64, month_day_time: (&[u8], [u8; 2], &[u8]), now: Option<u64>) -> u64 {
    let Some(now) = now.and_then(|t| format_http_date(t).ok()) else {
        return short.saturating_add(if short >= 70 { 1900 } else { 2000 });
    };
    let this_year = decimal(&now[12..16]).unwrap_or(1970);
    let century = this_year.saturating_sub(this_year % 100);
    let mut year = century.saturating_add(short);
    let ahead = this_year.saturating_add(50);
    if year > ahead {
        year = year.saturating_sub(100);
    } else if year.saturating_add(50) <= this_year {
        year = year.saturating_add(100);
    }
    let (month, day, time) = month_day_time;
    let now_in_year = (month_number(&now[8..11]), [now[5], now[6]], &now[17..25]);
    if year == ahead && (month_number(month), day, time) > now_in_year {
        year = year.saturating_sub(100);
    }
    year
}

/// 1 to 12 for a month name, 0 otherwise (the date is then refused by [`assemble`]).
fn month_number(name: &[u8]) -> usize {
    b"JanFebMarAprMayJunJulAugSepOctNovDec"
        .chunks(3)
        .position(|m| m == name)
        .map_or(0, |i| i.saturating_add(1))
}

/// `rfc850-date` (RFC 9110 section 5.6.7 paragraph 14), such as `Sunday, 06-Nov-94 08:49:37 GMT`.
fn rfc850_date(text: &[u8], now: Option<u64>) -> Option<DateValue> {
    const DAYS: [&str; 7] = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let comma = text.iter().position(|&b| b == b',')?;
    let (name, rest) = text.split_at_checked(comma)?;
    DAYS.iter().find(|d| d.as_bytes() == name)?;
    // ", 06-Nov-94 08:49:37 GMT"
    let rest: &[u8; 24] = rest.try_into().ok()?;
    if &rest[..2] != b", "
        || rest[4] != b'-'
        || rest[8] != b'-'
        || rest[11] != b' '
        || &rest[20..] != b" GMT"
    {
        return None;
    }
    let day = [rest[2], rest[3]];
    let month = &rest[5..8];
    let time = &rest[12..20];
    let year = full_year(decimal(&rest[9..11])?, (month, day, time), now);
    assemble(name.get(..3)?, day, month, year, time)
}

/// `asctime-date` (RFC 9110 section 5.6.7 paragraph 15), such as `Sun Nov  6 08:49:37 1994`.
fn asctime_date(text: &[u8]) -> Option<DateValue> {
    let text: &[u8; 24] = text.try_into().ok()?;
    if text[3] != b' ' || text[7] != b' ' || text[10] != b' ' || text[19] != b' ' {
        return None;
    }
    // `date3` pads a one-digit day with a space; IMF-fixdate pads it with a zero.
    let tens = if text[8] == b' ' { b'0' } else { text[8] };
    let year = decimal(&text[20..24])?;
    assemble(
        &text[..3],
        [tens, text[9]],
        &text[4..7],
        year,
        &text[11..19],
    )
}

/// An HTTP-date in any of the three formats a recipient MUST accept (RFC 9110 section 5.6.7
/// paragraph 7), case-sensitive (paragraph 16). As in [`parse_http_date`], the day must exist, the
/// day name must agree with it, and a leap second (`:60`) is refused.
fn http_date(text: &str, now: Option<u64>) -> Option<DateValue> {
    let b = text.as_bytes();
    imf_date(b)
        .or_else(|| rfc850_date(b, now))
        .or_else(|| asctime_date(b))
}

/// The date of `If-Modified-Since` or `If-Unmodified-Since`, or `None` when the field has to be
/// ignored: absent, repeated or not an HTTP-date.
fn date_field(headers: &[(String, String)], name: &str, now: Option<u64>) -> Option<DateValue> {
    match singleton(headers, name) {
        Single::One(value) => http_date(value, now),
        Single::Absent | Single::Repeated => None,
    }
}

/// Whether the `If-Range` value is true (RFC 9110 section 13.1.5 paragraphs 9 to 12).
fn if_range_holds(value: &str, current: Option<&Validators<'_>>) -> bool {
    let Some(current) = current else {
        return false;
    };
    // An HTTP-date has no DQUOTE, so what parses as an entity tag is one (paragraph 5).
    if let Some(given) = EntityTag::parse(value) {
        return current.etag.is_some_and(|have| given.strong_eq(&have));
    }
    // A date must be a strong validator and match `Last-Modified` exactly (paragraphs 10 and 14),
    // so it is compared with the field value this crate would send.
    current.last_modified_is_strong
        && current
            .last_modified
            .and_then(|t| format_http_date(t).ok())
            .is_some_and(|sent| sent == value.as_bytes())
}

/// Evaluates the preconditions of a request in the order of RFC 9110 section 13.2.2 paragraph 3.
///
/// * `headers` are the request's field lines, as in [`crate::Request::headers`] (names are matched
///   without regard to case). Only `If-Match`, `If-Unmodified-Since`, `If-None-Match`,
///   `If-Modified-Since`, `If-Range` and the presence of `Range` are looked at.
/// * `current` holds the validators of the selected representation, or is `None` if the target
///   resource has no current representation (which `*` asks about). Pass
///   `Some(&Validators::default())` for a representation that has no validators. For a `GET` or
///   `HEAD` of something that does not exist, answer 404 without calling this.
/// * `now` is the time in seconds since the Unix epoch, if the caller has a clock. It is used only
///   to read the two-digit year of an obsolete date (section 5.6.7 paragraph 18); without it `70`
///   to `99` mean 19xx and `00` to `69` mean 20xx.
#[must_use]
pub fn evaluate_preconditions(
    method: CondMethod,
    headers: &[(String, String)],
    current: Option<&Validators<'_>>,
    now: Option<u64>,
) -> CondOutcome {
    if method == CondMethod::NoSelection {
        return CondOutcome::Proceed;
    }
    let read = matches!(method, CondMethod::Get | CondMethod::Head);
    let etag = current.and_then(|c| c.etag);
    let modified = current.and_then(|c| c.last_modified).map(DateValue::At);

    // Step 1: If-Match, compared strongly (section 13.1.1 paragraphs 2 and 9).
    let strong = |tag: &EntityTag<'_>| etag.is_some_and(|have| have.strong_eq(tag));
    if let Some(field) = tag_field(headers, "if-match", strong) {
        let holds = match field {
            TagField::Any => current.is_some(),
            TagField::List { matched } => matched,
            TagField::Invalid => false,
        };
        if !holds {
            return CondOutcome::PreconditionFailed;
        }
    // Step 2: If-Unmodified-Since, only without If-Match (section 13.1.4 paragraphs 5, 6, 12).
    } else if let (Some(modified), Some(since)) =
        (modified, date_field(headers, "if-unmodified-since", now))
    {
        if modified > since {
            return CondOutcome::PreconditionFailed;
        }
    }

    // Step 3: If-None-Match, compared weakly (section 13.1.2 paragraphs 2, 10, 11).
    let weak = |tag: &EntityTag<'_>| etag.is_some_and(|have| have.weak_eq(tag));
    if let Some(field) = tag_field(headers, "if-none-match", weak) {
        let holds = match field {
            TagField::Any => current.is_none(),
            TagField::List { matched } => !matched,
            TagField::Invalid => true,
        };
        if !holds {
            return if read {
                CondOutcome::NotModified
            } else {
                CondOutcome::PreconditionFailed
            };
        }
    // Step 4: If-Modified-Since, only for GET and HEAD without If-None-Match (section 13.1.3
    // paragraphs 5, 6, 14).
    } else if read {
        if let (Some(modified), Some(since)) =
            (modified, date_field(headers, "if-modified-since", now))
        {
            if modified <= since {
                return CondOutcome::NotModified;
            }
        }
    }

    // Step 5: If-Range, only for a GET that has a Range (section 13.1.5 paragraphs 6 and 13).
    if method == CondMethod::Get && lines(headers, "range").next().is_some() {
        let ignore = match singleton(headers, "if-range") {
            Single::Absent => false,
            Single::One(value) => !if_range_holds(value, current),
            Single::Repeated => true,
        };
        if ignore {
            return CondOutcome::ProceedIgnoringRange;
        }
    }

    // Step 6.
    CondOutcome::Proceed
}
