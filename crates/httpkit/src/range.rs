//! Single byte-range evaluation (RFC 9110 sections 14.1.2 and 14.2).
//!
//! Policy, all of it permitted by the RFC because a server MAY ignore `Range` (section 14.2,
//! paragraph 3):
//!
//! * one satisfiable range (`a-b`, `a-`, `-n`) gives [`RangeOutcome::Partial`] (206);
//! * one well-formed but unsatisfiable range gives [`RangeOutcome::Unsatisfiable`] (416);
//! * several ranges, an unknown unit, a malformed specifier, or an empty representation give
//!   [`RangeOutcome::Full`]: the whole file with 200. No `multipart/byteranges` is generated
//!   (section 14.2, paragraph 6 and section 17.15 permit refusing or ignoring many ranges).

/// What to do with a `Range` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeOutcome {
    /// Ignore the header and send the whole representation (200).
    Full,
    /// Send bytes `start..=end` (206); `end < len` always holds.
    Partial {
        /// First offset, inclusive.
        start: u64,
        /// Last offset, inclusive.
        end: u64,
    },
    /// Answer 416 with `Content-Range: bytes */len`.
    Unsatisfiable,
}

/// Parses decimal digits, saturating instead of overflowing (RFC 9110 section 14.1.2, paragraph
/// 13). Returns `None` unless the string is one or more ASCII digits.
fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut v: u64 = 0;
    for b in s.bytes() {
        v = v
            .saturating_mul(10)
            .saturating_add(u64::from(b.wrapping_sub(b'0')));
    }
    Some(v)
}

/// Whether the numeral `a` is smaller than the numeral `b`, at any length. Both are ASCII digits.
fn numeral_below(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    (a.len(), a) < (b.len(), b)
}

/// Evaluates a `Range` field value against a representation of `len` octets. Pass `None` when the
/// request has no `Range`, has more than one `Range` field line, or is not a `GET`.
#[must_use]
pub fn evaluate_range(header: Option<&str>, len: u64) -> RangeOutcome {
    let Some(value) = header else {
        return RangeOutcome::Full;
    };
    // An empty representation: ignored (section 14.2, paragraph 7).
    if len == 0 {
        return RangeOutcome::Full;
    }
    let value = value.trim_matches([' ', '\t']);
    let Some((unit, set)) = value.split_once('=') else {
        return RangeOutcome::Full;
    };
    // Unknown unit: MUST be ignored (section 14.2, paragraph 5).
    if !unit.eq_ignore_ascii_case("bytes") {
        return RangeOutcome::Full;
    }
    // OWS after "=" is accepted (RFC 9110 errata 7306 on section 14.1.1).
    let set = set.trim_matches([' ', '\t']);
    if set.contains(',') {
        return RangeOutcome::Full;
    }
    if let Some(n) = set.strip_prefix('-') {
        // suffix-range
        return match digits(n) {
            None => RangeOutcome::Full,
            Some(0) => RangeOutcome::Unsatisfiable,
            Some(n) => RangeOutcome::Partial {
                start: len.saturating_sub(n),
                end: len.saturating_sub(1),
            },
        };
    }
    let Some((first_text, last_text)) = set.split_once('-') else {
        return RangeOutcome::Full;
    };
    let Some(first) = digits(first_text) else {
        return RangeOutcome::Full;
    };
    let last = if last_text.is_empty() {
        None
    } else {
        match digits(last_text) {
            // last-pos below first-pos is invalid (section 14.1.1, paragraph 6). The numerals are
            // compared as text: two that both saturate would otherwise look equal.
            Some(l) if !numeral_below(last_text, first_text) => Some(l),
            _ => return RangeOutcome::Full,
        }
    };
    if first >= len {
        return RangeOutcome::Unsatisfiable;
    }
    RangeOutcome::Partial {
        start: first,
        end: last.map_or(len.saturating_sub(1), |l| l.min(len.saturating_sub(1))),
    }
}
