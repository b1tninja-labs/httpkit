# Evidence: conditional requests (`cond.rs`)

`crates/httpkit/src/cond.rs` evaluates preconditions; it is not wired into `Session`, so the server still ignores
every precondition field and the conformance gap that `README.md` records is unchanged. Tests are in
`crates/httpkit/tests/cond.rs` and use only the public API.

## Sources

Read through the primarysource MCP server on 2026-12-13: RFC 9110 sections 5.3, 5.5, 5.6.1, 5.6.7, 8.8, 13.1, 13.2,
14.2, 15.4.5 and 15.5.13, and RFC 5322 section 3.3. None of RFC 9110's verified errata (7105, 7109, 7138, 7306, 7419,
8268) is on a section this module implements, and it has no open one; 7306 concerns `Range` syntax, which `range.rs`
already follows. RFC 5322 erratum 6639 (verified) concerns the mail `zone` rule, which HTTP-date does not use.

## HTTP-date

RFC 9110 5.6.7 paragraph 7 says a recipient MUST accept all three formats. `date::parse_http_date` is published and
reads only IMF-fixdate, so it is unchanged; `cond.rs` rewrites an `rfc850-date` or an `asctime-date` into IMF-fixdate
and hands it to that parser, which also checks the day name and the day of the month. Choices:

* A two-digit year follows paragraph 18 against the caller's `now`. With no clock (the RFC does not say), `70` to `99`
  are 19xx and `00` to `69` are 20xx.
* A valid date before 1970 is kept as "before every modification time", not ignored: ignoring it would turn an
  `If-Unmodified-Since` that must fail into one that passes.
* A leap second (`:60`) is refused and the field ignored, as `date::parse_http_date` already does.
* An `If-Range` date is compared as text with the IMF-fixdate the server would send (13.1.5 paragraphs 10 and 14), and
  only when the caller says the modification time is a strong validator (8.8.2.2). An obsolete-format spelling of the
  same instant does not match, and the range is ignored.

## Precedence

`every_combination_of_the_precedence_steps` runs 3456 rows: four method classes, three states of `If-Match`, four of
`If-Unmodified-Since`, three of `If-None-Match`, four of `If-Modified-Since`, three of `If-Range`, and `Range` present
or absent, against the steps of 13.2.2 paragraph 3 written out again in the test. `precedence_rows` states the same
order as hand-written rows, so the test does not rest on one transcription.

## Bounded work

Each field line is read once without allocating. `huge_and_hostile_tag_lists` gives it 200,000 members, a million
empty elements, unterminated quotes of a megabyte and 100,000 field lines.

## Mutation sweep

One expression changed per mutant, in a copy of the worktree outside the repository, then
`cargo test -p httpkit --lib --test cond --no-fail-fast`. Baseline passed before the first mutant.
**131 mutants, no compile errors: 129 killed, 2 survived, both equivalent.** The full run killed 127 and left four;
Y23 and I06 got tests and were re-run with Y22 and R02, and the table shows that later result for all four.

The two survivors cannot change what the module does:

* **Y22** numbers the months 0 to 11 instead of 1 to 12. The numbers are only compared with each other, and a month
  name that is not found belongs to a date that is refused whatever year it was given.
* **R02** lets an `rfc850-date` be longer than 24 octets after the day name. The next tests require everything from
  octet 20 to be exactly ` GMT`, which already fixes the length.

An earlier, partial pass found survivors that are now tests: an unterminated tag followed by a space and a comma
(T06), HTAB around a value (L03), a match on a field line past the ninth (F07), a non-digit whose offset from `0`
spells a valid year (N01), and a year below 1000 (A01). The case added for A01 also exposed a defect: a date before
1570 was checked 400 years later, which is still before 1970, so it was ignored. It is now checked 2000 years later
(mutant D03b is the old code). Line numbers are those of the final `cond.rs`.

| Id | Line | Mutation | Result: first failing test (failing count) |
|---|---|---|---|
| E01 | 77 | `b == 0x21 \|\|` => `b == 0x22 \|\|` | `commas_inside_a_tag_do_not_split_it` (16) |
| E02 | 77 | `(0x23..=0x7e)` => `(0x24..=0x7e)` | `entity_tag_grammar` (1) |
| E03 | 77 | `(0x23..=0x7e)` => `(0x23..0x7e)` | `entity_tag_grammar` (1) |
| E04 | 77 | `(0x23..=0x7e)` => `(0x23..=0x7f)` | `entity_tag_grammar` (1) |
| E05 | 77 | `(0x23..=0x7e)` => `(0x22..=0x7e)` | `every_combination_of_the_precedence_steps` (16) |
| E06 | 77 | `(0x23..=0x7e)` => `(0x20..=0x7e)` | `if_none_match` (16) |
| E07 | 77 | `\|\| b >= 0x80` => `\|\| b > 0xff` | `entity_tag_grammar` (1) |
| T01 | 90 | `text.strip_prefix("W/")` => `text.strip_prefix("w/")` | `entity_tag_grammar` (6) |
| T02 | 91 | `Some(rest) => (true, rest),` => `Some(rest) => (false, rest),` | `entity_tag_comparison_table` (5) |
| T03 | 92 | `None => (false, text),` => `None => (true, text),` | `entity_tag_comparison_table` (7) |
| T04 | 94 | `let rest = rest.strip_prefix('"')?;` => `let rest = rest.strip_prefix('"').unwrap_or(rest);` | `entity_tag_grammar` (1) |
| T05 | 95 | `position(\|b\| !is_etagc(b))?` => `position(\|b\| b == b'"')?` | `entity_tag_grammar` (1) |
| T06 | 97 | `let tail = tail.strip_prefix('"')?;` => `let tail = tail.strip_prefix('"').unwrap_or(tail);` | `if_none_match` (1) |
| T07 | 107 | `Some((tag, "")) => Some(tag),` => `Some((tag, _)) => Some(tag),` | `entity_tag_grammar` (2) |
| C01 | 128 | `!self.weak && !other.weak && self.opaque == other.opaque` => `!other.weak && self.opaque == other.opaque` | `entity_tag_comparison_table` (2) |
| C02 | 128 | `!self.weak && !other.weak && self.opaque == other.opaque` => `!self.weak && self.opaque == other.opaque` | `entity_tag_comparison_table` (2) |
| C03 | 128 | `!self.weak && !other.weak && self.opaque == other.opaque` => `!self.weak && !other.weak` | `precedence_rows` (6) |
| C04 | 135 | `self.opaque == other.opaque` => `self.opaque == other.opaque && !self.weak` | `entity_tag_comparison_table` (2) |
| C05 | 135 | `self.opaque == other.opaque` => `self.opaque.eq_ignore_ascii_case(other.opaque)` | `if_none_match` (1) |
| C06 | 115 | `self.weak` => `!self.weak` | `entity_tag_grammar` (2) |
| W01 | 148 | `W/\"{len:x}-{mtime:x}\"` => `\"{len:x}-{mtime:x}\"` | `weak_etag_is_weak_and_parses` (1) |
| W02 | 148 | `W/\"{len:x}-{mtime:x}\"` => `W/\"{mtime:x}-{len:x}\"` | `weak_etag_is_weak_and_parses` (1) |
| W03 | 148 | `W/\"{len:x}-{mtime:x}\"` => `W/\"{len}-{mtime}\"` | `weak_etag_is_weak_and_parses` (1) |
| L01 | 180 | `.filter(move \|(n, _)\| n.eq_ignore_ascii_case(name))` => `.filter(move \|(n, _)\| n == name)` | `field_names_and_surrounding_whitespace` (1) |
| L02 | 181 | `v.trim_matches([' ', '\t'])` => `v.as_str()` | `field_names_and_surrounding_whitespace` (1) |
| L03 | 181 | `v.trim_matches([' ', '\t'])` => `v.trim_matches([' '])` | `field_names_and_surrounding_whitespace` (1) |
| S01 | 194 | `(None, _) => Single::Absent,` => `(None, _) => Single::Repeated,` | `every_combination_of_the_precedence_steps` (1) |
| S02 | 196 | `(Some(_), Some(_)) => Single::Repeated,` => `(Some(value), Some(_)) => Single::One(value),` | `if_range` (2) |
| P01 | 206 | `trim_start_matches([' ', '\t', ','])` => `trim_start_matches([' ', ','])` | `if_match` (1) |
| P02 | 206 | `trim_start_matches([' ', '\t', ','])` => `trim_start_matches([' ', '\t'])` | `commas_inside_a_tag_do_not_split_it` (4) |
| P03 | 208 | `return Some(matched);` => `return Some(true);` | `a_representation_without_validators` (9) |
| P04 | 211 | `matched \|= is_hit(&tag);` => `matched = is_hit(&tag);` | `if_match` (3) |
| P05 | 212 | `rest = tail.trim_start_matches([' ', '\t']);` => `rest = tail;` | `if_match` (1) |
| P06 | 213 | `if !(rest.is_empty() \|\| rest.starts_with(',')) {` => `if false {` | `if_match` (1) |
| P07 | 210 | `let (tag, tail) = take_tag(rest)?;` => `let Some((tag, tail)) = take_tag(rest) else { return Some(matched) };` | `if_none_match` (3) |
| F01 | 227 | `if first == "*" && all.peek().is_none() {` => `if first == "*" {` | `repeated_tag_fields_are_one_list` (1) |
| F02 | 227 | `if first == "*" && all.peek().is_none() {` => `if false {` | `a_representation_without_validators` (5) |
| F03 | 227 | `if first == "*" && all.peek().is_none() {` => `if first.starts_with('*') && all.peek().is_none() {` | `if_none_match` (2) |
| F04 | 233 | `Some(m) => matched \|= m,` => `Some(m) => matched = m,` | `repeated_tag_fields_are_one_list` (1) |
| F05 | 234 | `None => return Some(TagField::Invalid),` => `None => {}` | `repeated_tag_fields_are_one_list` (1) |
| F06 | 231 | `core::iter::once(first).chain(all)` => `core::iter::once(first)` | `repeated_tag_fields_are_one_list` (2) |
| F07 | 231 | `core::iter::once(first).chain(all)` => `core::iter::once(first).chain(all.take(9))` | `huge_and_hostile_tag_lists` (1) |
| D01 | 253 | `Ok(secs) => Some(DateValue::At(secs)),` => `Ok(secs) => Some(DateValue::At(secs + 1)),` | `every_combination_of_the_precedence_steps` (6) |
| D02 | 259 | `parse_http_date(&later).ok()?;` => (deleted) | `dates_before_the_epoch` (1) |
| D03 | 258 | `year + 2000` => `year + 1900` | `dates_before_the_epoch` (1) |
| D03b | 258 | `year + 2000` => `year + 400` | `dates_before_the_epoch` (1) |
| D04 | 260 | `Some(DateValue::BeforeEpoch)` => `None` | `dates_before_the_epoch` (1) |
| D05 | 244 | `BeforeEpoch, / At(u64),` => `At(u64), / BeforeEpoch,` | `dates_before_the_epoch` (1) |
| N01 | 267 | `b.is_ascii_digit().then(\|\| v * 10 + u64::from(b - b'0'))` => `Some(v * 10 + u64::from(b.wrapping_sub(b'0')))` | `malformed_obsolete_dates_are_ignored` (1) |
| N02 | 267 | `v * 10 + u64::from` => `v * 8 + u64::from` | `all_three_date_formats` (3) |
| A01 | 279 | `let year = format!("{year:04}");` => `let year = format!("{year}");` | `dates_before_the_epoch` (1) |
| Y01 | 301 | `if short >= 70 {` => `if short > 70 {` | `two_digit_years` (1) |
| Y02 | 301 | `if short >= 70 {` => `if short >= 69 {` | `two_digit_years` (1) |
| Y03 | 301 | `{ 1900 } else { 2000 }` => `{ 2000 } else { 2000 }` | `all_three_date_formats` (2) |
| Y04 | 301 | `{ 1900 } else { 2000 }` => `{ 1900 } else { 1900 }` | `two_digit_years` (1) |
| Y05 | 303 | `decimal(&now[12..16]).unwrap_or(1970)` => `1970` | `all_three_date_formats` (2) |
| Y06 | 304 | `this_year - this_year % 100 + short` => `1900 + short` | `two_digit_years` (1) |
| Y07 | 305 | `if year > this_year + 50 {` => `if year >= this_year + 50 {` | `two_digit_years` (1) |
| Y08 | 305 | `if year > this_year + 50 {` => `if year > this_year + 49 {` | `two_digit_years` (1) |
| Y09 | 305 | `if year > this_year + 50 {` => `if year > this_year + 51 {` | `two_digit_years` (1) |
| Y10 | 306 | `year -= 100; / } else if` => `year -= 0; / } else if` | `all_three_date_formats` (2) |
| Y11 | 307 | `} else if year + 50 <= this_year {` => `} else if year + 50 < this_year {` | `two_digit_years` (1) |
| Y12 | 307 | `} else if year + 50 <= this_year {` => `} else if false {` | `two_digit_years` (1) |
| Y13 | 308 | `year += 100;` => `year += 0;` | `two_digit_years` (1) |
| Y14 | 311 | `[now[5], now[6]]` => `[b'0', b'0']` | `two_digit_years` (1) |
| Y15 | 311 | `&now[17..25]);` => `&now[17..19]);` | `two_digit_years` (1) |
| Y16 | 311 | `month_number(&now[8..11])` => `0` | `two_digit_years` (1) |
| Y17 | 312 | `if year == this_year + 50 && (month_number(month), day, time) > now_in_year {` => `if year == this_year + 50 && (month_number(month), day, time) >= now_in_year {` | `two_digit_years` (1) |
| Y18 | 312 | `if year == this_year + 50 && (month_number(month), day, time) > now_in_year {` => `if year == this_year + 50 {` | `two_digit_years` (1) |
| Y19 | 312 | `if year == this_year + 50 && (month_number(month), day, time) > now_in_year {` => `if (month_number(month), day, time) > now_in_year {` | `all_three_date_formats` (2) |
| Y20 | 312 | `if year == this_year + 50 && (month_number(month), day, time) > now_in_year {` => `if false {` | `two_digit_years` (1) |
| Y21 | 313 | `year -= 100; / } / year` => `year -= 0; / } / year` | `two_digit_years` (1) |
| Y22 | 323 | `.map_or(0, \|i\| i + 1)` => `.map_or(0, \|i\| i)` | SURVIVED |
| Y23 | 323 | `.map_or(0, \|i\| i + 1)` => `.map_or(0, \|_\| 1)` | `two_digit_years` (1) |
| R01 | 339 | `DAYS.iter().find(\|d\| d.as_bytes() == name)?;` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| R02 | 341 | `if rest.len() != 24` => `if rest.len() < 24` | SURVIVED |
| R03 | 342 | `\|\| &rest[..2] != b", "` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| R04 | 343 | `\|\| rest[4] != b'-'` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| R05 | 344 | `\|\| rest[8] != b'-'` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| R06 | 345 | `\|\| rest[11] != b' '` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| R07 | 346 | `\|\| &rest[20..] != b" GMT"` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| R08 | 350 | `let day = [rest[2], rest[3]];` => `let day = [b'0', rest[3]];` | `all_three_date_formats` (3) |
| R09 | 353 | `full_year(decimal(&rest[9..11])?, (month, day, time), now)` => `full_year(decimal(&rest[9..11])?, (month, day, time), None)` | `two_digit_years` (2) |
| R10 | 354 | `assemble(&name[..3], day, month, year, time)` => `assemble(&name[..3], day, month, 1994, time)` | `dates_before_the_epoch` (3) |
| X01 | 359 | `if text.len() != 24` => `if text.len() < 24` | `malformed_obsolete_dates_are_ignored` (1) |
| X02 | 360 | `\|\| text[3] != b' '` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| X03 | 361 | `\|\| text[7] != b' '` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| X04 | 362 | `\|\| text[10] != b' '` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| X05 | 363 | `\|\| text[19] != b' '` => (deleted) | `malformed_obsolete_dates_are_ignored` (1) |
| X06 | 368 | `if text[8] == b' ' { b'0' } else { text[8] }` => `text[8]` | `all_three_date_formats` (2) |
| X07 | 368 | `if text[8] == b' ' { b'0' } else { text[8] }` => `b'0'` | `all_three_date_formats` (2) |
| H01 | 385 | `.or_else(\|\| rfc850_date(b, now))` => (deleted) | `all_three_date_formats` (3) |
| H02 | 386 | `.or_else(\|\| asctime_date(b))` => (deleted) | `dates_before_the_epoch` (2) |
| H03 | 384 | `imf_date(b) / .or_else(\|\| rfc850_date(b, now))` => `rfc850_date(b, now)` | `all_three_date_formats` (6) |
| H04 | 393 | `Single::One(value) => http_date(value, now), / Single::Absent \| Single::Repeated => None,` => `Single::One(value) => http_date(value, None), / Single::Absent \| Single::Repeated => None,` | `dates_before_the_epoch` (2) |
| I01 | 400 | `let Some(current) = current else { / return false; / };` => `let Some(current) = current else { / return true; / };` | `no_current_representation` (1) |
| I02 | 405 | `return current.etag.is_some_and(\|have\| given.strong_eq(&have));` => `return current.etag.is_some_and(\|have\| given.weak_eq(&have));` | `if_range` (2) |
| I03 | 405 | `return current.etag.is_some_and(\|have\| given.strong_eq(&have));` => `return current.etag.is_none_or(\|have\| given.strong_eq(&have));` | `a_representation_without_validators` (1) |
| I04 | 409 | `current.last_modified_is_strong / && current` => `current` | `if_range_date_needs_a_strong_modification_time` (1) |
| I05 | 413 | `.is_some_and(\|sent\| sent == value.as_bytes())` => `.is_some_and(\|sent\| sent.as_slice() >= value.as_bytes())` | `if_range` (1) |
| I06 | 413 | `.is_some_and(\|sent\| sent == value.as_bytes())` => `.is_none_or(\|sent\| sent == value.as_bytes())` | `if_range_date_needs_a_strong_modification_time` (1) |
| V01 | 435 | `if method == CondMethod::NoSelection {` => `if false {` | `if_none_match` (2) |
| V02 | 438 | `matches!(method, CondMethod::Get \| CondMethod::Head)` => `matches!(method, CondMethod::Get)` | `date_fields` (3) |
| V03 | 438 | `matches!(method, CondMethod::Get \| CondMethod::Head)` => `matches!(method, CondMethod::Head)` | `every_combination_of_the_precedence_steps` (14) |
| V04 | 438 | `matches!(method, CondMethod::Get \| CondMethod::Head)` => `true` | `date_fields` (3) |
| V05 | 443 | `have.strong_eq(tag));` => `have.weak_eq(tag));` | `if_match` (2) |
| V06 | 446 | `TagField::Any => current.is_some(),` => `TagField::Any => true,` | `no_current_representation` (1) |
| V07 | 447 | `TagField::List { matched } => matched,` => `TagField::List { matched } => !matched,` | `a_representation_without_validators` (7) |
| V08 | 448 | `TagField::Invalid => false,` => `TagField::Invalid => true,` | `repeated_tag_fields_are_one_list` (3) |
| V09 | 450 | `if !holds { / return CondOutcome::PreconditionFailed;` => `if false { / return CondOutcome::PreconditionFailed;` | `a_representation_without_validators` (7) |
| V10 | 457 | `if modified > since {` => `if modified >= since {` | `date_fields` (2) |
| V11 | 457 | `if modified > since {` => `if modified < since {` | `dates_before_the_epoch` (4) |
| V12 | 455 | `"if-unmodified-since", now)` => `"if-modified-since", now)` | `all_three_date_formats` (6) |
| V13 | 463 | `have.weak_eq(tag));` => `have.strong_eq(tag));` | `if_none_match` (4) |
| V14 | 466 | `TagField::Any => current.is_none(),` => `TagField::Any => false,` | `no_current_representation` (1) |
| V15 | 467 | `TagField::List { matched } => !matched,` => `TagField::List { matched } => matched,` | `a_representation_without_validators` (11) |
| V16 | 468 | `TagField::Invalid => true,` => `TagField::Invalid => false,` | `if_none_match` (4) |
| V17 | 471 | `return if read {` => `return if true {` | `if_none_match` (2) |
| V18 | 471 | `return if read {` => `return if false {` | `commas_inside_a_tag_do_not_split_it` (10) |
| V19 | 479 | `} else if read {` => `} else if true {` | `date_fields` (2) |
| V20 | 483 | `if modified <= since {` => `if modified < since {` | `all_three_date_formats` (7) |
| V21 | 483 | `if modified <= since {` => `if modified >= since {` | `all_three_date_formats` (6) |
| V22 | 490 | `method == CondMethod::Get && lines` => `method != CondMethod::Other && lines` | `if_range` (2) |
| V23 | 490 | `&& lines(headers, "range").next().is_some()` => (deleted) | `every_combination_of_the_precedence_steps` (2) |
| V24 | 492 | `Single::Absent => false,` => `Single::Absent => true,` | `every_combination_of_the_precedence_steps` (1) |
| V25 | 493 | `Single::One(value) => !if_range_holds(value, current),` => `Single::One(value) => if_range_holds(value, current),` | `a_representation_without_validators` (8) |
| V26 | 494 | `Single::Repeated => true,` => `Single::Repeated => false,` | `if_range` (1) |
| V27 | 440 | `let modified = current.and_then(\|c\| c.last_modified).map(DateValue::At);` => `let modified = current.map(\|c\| DateValue::At(c.last_modified.unwrap_or(0)));` | `a_representation_without_validators` (1) |
| V28 | 501 | `// Step 6. / CondOutcome::Proceed` => `// Step 6. / CondOutcome::ProceedIgnoringRange` | `commas_inside_a_tag_do_not_split_it` (17) |
| M01 | 56 | `crate::request::Method::Get => Self::Get,` => `crate::request::Method::Get => Self::Head,` | `methods_convert` (1) |
| M02 | 57 | `crate::request::Method::Head => Self::Head,` => `crate::request::Method::Head => Self::Get,` | `methods_convert` (1) |
