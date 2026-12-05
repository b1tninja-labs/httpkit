# Evidence for the response modules (`date`, `chunked_out`)

Written 2026-12-05. These two modules are self-contained and are not yet called by `session.rs`; the rows they serve stay
`[open]` until the session uses them (see the last section).

## Sources read for these modules

Read through the primarysource tools on 2026-12-05, none of the sections has a verified erratum: RFC 9110 5.6.7, 6.6.1, 8.6;
RFC 9112 6.1, 6.2 paragraph 2, 6.3, 7.1; RFC 5322 3.3 (its one verified erratum, eid 6639, concerns the obsolete `obs-zone`
and does not touch the date this crate writes). `rfc_errata` for RFC 9110 and RFC 9112 lists no entry for those sections
(RFC 9112 eid 7214 was rejected: it reads `HEXDIG` as upper case only, and the verifier notes that ABNF strings are case
insensitive; the encoder writes lowercase by its own choice, documented in `chunked_out.rs`).

Choices the RFC does not make: lowercase hexadecimal chunk sizes; the parser accepts only the preferred format and rejects
second `60` (the grammar allows it, no Unix count names it); the parser checks the day name against the date and the day
against the month (RFC 5322 3.3 paragraph 19, which RFC 9110 5.6.7 paragraph 17 makes the semantics of those parts).

## Mutation sweep

One expression changed per mutant, in a copy of the worktree outside the repository, then
`cargo test --lib --test date --test chunked_out --no-fail-fast` (the tests that reach these two modules; the other suites
do not call them). Baseline passed before the first mutant. **84 mutants, 84 killed, 0 survived, 0 compile errors.**

First pass found ten survivors (P07a, P07b, a three-way redundancy in the parser's round-trip check, and the separator
checks at octets 4, 7, 11, 19, 22, 25 that the shorter-by-one test strings never reached) plus one in the encoder
(the byte count returned when `out` already held data, C05). Each got a test, the parser's redundant triple check became one
tuple comparison (so no sub-expression can be removed unnoticed), and the whole sweep was re-run from a fresh copy:
`date_parser_refuses_everything_but_the_preferred_format` now replaces every octet of a valid value with four different
bytes and demands a refusal, and also pins `00 Jan 1970` and day 32 before the epoch as malformed rather than early;
`chunk_framing_is_size_crlf_data_crlf` checks the return value against a non-empty `out`. No survivor is claimed
equivalent. File and line are in the final versions of the files.

| Id | File:line | Mutation | Killing test (first listed of those that failed) |
|---|---|---|---|
| D01 | `date.rs:20` | `253_402_300_799; => 253_402_300_800;` | `date_every_day_1970_to_9999_follows_the_calendar` (2 failing) |
| D02 | `date.rs:87` | `unix_secs > MAX_HTTP_DATE_SECS => unix_secs >= MAX_HTTP_DATE_SECS` | `date_every_day_1970_to_9999_follows_the_calendar` (2 failing) |
| D03 | `date.rs:52` | `days + 719_468 => days + 719_467` | `date::tests::civil_round_trip_over_every_day` (7 failing) |
| D04 | `date.rs:53` | `let era = z / 146_097; => let era = z / 146_096;` | `date::tests::civil_round_trip_over_every_day` (5 failing) |
| D04b | `date.rs:54` | `let doe = z % 146_097; => let doe = z % 146_096;` | `date::tests::civil_round_trip_over_every_day` (7 failing) |
| D05 | `date.rs:55` | `doe - doe / 1460 => doe - doe / 1461` | `date::tests::civil_round_trip_over_every_day` (6 failing) |
| D06 | `date.rs:55` | `doe / 36_524 => doe / 36_525` | `date_every_day_1970_to_9999_follows_the_calendar` (3 failing) |
| D07 | `date.rs:55` | `doe / 146_096 => doe / 146_097` | `date::tests::civil_round_trip_over_every_day` (4 failing) |
| D08 | `date.rs:56` | `yoe / 4 - yoe / 100); => yoe / 4 + yoe / 100);` | `date::tests::civil_round_trip_over_every_day` (8 failing) |
| D09 | `date.rs:57` | `(5 * doy + 2) / 153 => (5 * doy + 3) / 153` | `date::tests::civil_round_trip_over_every_day` (4 failing) |
| D10 | `date.rs:58` | `(153 * mp + 2) / 5 + 1; => (153 * mp + 2) / 5;` | `date::tests::civil_round_trip_over_every_day` (7 failing) |
| D11 | `date.rs:59` | `if mp < 10 { mp + 3 } => if mp <= 10 { mp + 3 }` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D12 | `date.rs:59` | `mp - 9 } => mp - 10 }` | `date::tests::civil_round_trip_over_every_day` (7 failing) |
| D13 | `date.rs:60` | `u64::from(m <= 2); => u64::from(m < 2);` | `date::tests::civil_round_trip_over_every_day` (5 failing) |
| D14 | `date.rs:94` | `(days + 4) % 7).unwrap_or(0) => (days + 3) % 7).unwrap_or(0)` | `date_every_day_1970_to_9999_follows_the_calendar` (4 failing) |
| D15 | `date.rs:94` | `(days + 4) % 7).unwrap_or(0) => (days + 4) % 6).unwrap_or(0)` | `date_every_day_1970_to_9999_follows_the_calendar` (3 failing) |
| D16 | `date.rs:43` | `b"Tue", b"Wed" => b"Wed", b"Tue"` | `date_every_day_1970_to_9999_follows_the_calendar` (3 failing) |
| D17 | `date.rs:47` | `b"Oct", b"Nov" => b"Nov", b"Nov"` | `date_every_day_1970_to_9999_follows_the_calendar` (4 failing) |
| D17b | `date.rs:47` | `b"Jan", b"Feb" => b"Feb", b"Jan"` | `date_every_day_1970_to_9999_follows_the_calendar` (4 failing) |
| D18 | `date.rs:105` | `rem % 3600 / 60 => rem % 3600 / 61` | `date_known_instants` (2 failing) |
| D19 | `date.rs:103` | `rem / 3600 => rem / 3601` | `date_round_trip_seeded` (1 failing) |
| D20 | `date.rs:107` | `rem % 60 => rem % 61` | `date_every_day_1970_to_9999_follows_the_calendar` (3 failing) |
| D21 | `date.rs:101` | `y / 100) => y / 10)` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D21b | `date.rs:102` | `y % 100) => y % 10)` | `date_every_day_1970_to_9999_follows_the_calendar` (4 failing) |
| D22 | `date.rs:97` | `o[3] = b','; => o[3] = b';';` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D23 | `date.rs:104` | `o[19] = b':'; => o[19] = b' ';` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D23b | `date.rs:106` | `o[22] = b':'; => o[22] = b' ';` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D24 | `date.rs:108` | `copy_from_slice(b"GMT") => copy_from_slice(b"UTC")` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D25 | `date.rs:16` | `HTTP_DATE_LEN: usize = 29; => HTTP_DATE_LEN: usize = 30;` | `date_every_day_1970_to_9999_follows_the_calendar` (6 failing) |
| D26 | `date.rs:76` | `v / 10).unwrap_or(0) => v / 11).unwrap_or(0)` | `date_every_day_1970_to_9999_follows_the_calendar` (4 failing) |
| D26b | `date.rs:77` | `v % 10).unwrap_or(0) => v % 11).unwrap_or(0)` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D27 | `date.rs:98` | `put2(&mut o[5..7], d); => put2(&mut o[5..7], d + 1);` | `date_every_day_1970_to_9999_follows_the_calendar` (4 failing) |
| D28 | `date.rs:99` | `usize::try_from(m - 1) => usize::try_from(m - 2)` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D29 | `date.rs:108` | `o[26..29].copy_from_slice => o[25..28].copy_from_slice` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| D30 | `date.rs:107` | `put2(&mut o[23..25], rem % 60) => put2(&mut o[24..26], rem % 60)` | `date_every_day_1970_to_9999_follows_the_calendar` (5 failing) |
| P01 | `date.rs:66` | `let y = y - i64::from(m <= 2); => let y = y - i64::from(m < 2);` | `date::tests::civil_round_trip_over_every_day` (4 failing) |
| P02 | `date.rs:69` | `m + 9 } => m + 10 }` | `date::tests::civil_round_trip_over_every_day` (4 failing) |
| P03 | `date.rs:70` | `(153 * mp + 2) / 5 + d - 1; => (153 * mp + 2) / 5 + d;` | `date::tests::civil_round_trip_over_every_day` (5 failing) |
| P04 | `date.rs:71` | `yoe / 4 - yoe / 100 + doy => yoe / 4 + yoe / 100 + doy` | `date::tests::civil_round_trip_over_every_day` (5 failing) |
| P05 | `date.rs:72` | `era * 146_097 + doe - 719_468 => era * 146_096 + doe - 719_468` | `date::tests::civil_round_trip_over_every_day` (5 failing) |
| P05b | `date.rs:72` | `era * 146_097 + doe - 719_468 => era * 146_097 + doe - 719_467` | `date::tests::civil_round_trip_over_every_day` (5 failing) |
| P06a | `date.rs:169` | `hh > 23 => hh > 24` | `date_parser_refuses_impossible_and_inconsistent_dates` (1 failing) |
| P06b | `date.rs:169` | `mm > 59 => mm > 60` | `date_parser_refuses_impossible_and_inconsistent_dates` (1 failing) |
| P06c | `date.rs:169` | `ss > 59 => ss > 60` | `date_parser_refuses_impossible_and_inconsistent_dates` (1 failing) |
| P07a | `date.rs:173` | `(1..=31).contains(&day) => (0..=31).contains(&day)` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P07b | `date.rs:173` | `(1..=31).contains(&day) => (1..=32).contains(&day)` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P08 | `date.rs:186` | `(days + 4) % 7).ok() != Some(wd) => (days + 5) % 7).ok() != Some(wd)` | `date_known_instants` (4 failing) |
| P08b | `date.rs:186` | `if usize::try_from((days + 4) % 7).ok() != Some(wd) { => if false {` | `date_parser_refuses_impossible_and_inconsistent_dates` (1 failing) |
| P09a | `date.rs:183` | `if back != (Ok(year), Ok(mon), Ok(day)) => if false` | `date_parser_refuses_impossible_and_inconsistent_dates` (1 failing) |
| P09b | `date.rs:183` | `if back != (Ok(year), Ok(mon), Ok(day)) => if back == (Ok(year), Ok(mon), Ok(day))` | `date_known_instants` (4 failing) |
| P10a | `date.rs:151` | `\|\| b[3] != b',' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10b | `date.rs:152` | `\|\| b[4] != b' ' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10c | `date.rs:153` | `\|\| b[7] != b' ' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10d | `date.rs:154` | `\|\| b[11] != b' ' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10e | `date.rs:155` | `\|\| b[16] != b' ' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10f | `date.rs:156` | `\|\| b[19] != b':' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10g | `date.rs:157` | `\|\| b[22] != b':' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10h | `date.rs:158` | `\|\| b[25] != b' ' => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10i | `date.rs:159` | `\|\| &b[26..29] != b"GMT" => \|\| false` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P10j | `date.rs:150` | `b.len() != HTTP_DATE_LEN => b.len() < HTTP_DATE_LEN` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P11a | `date.rs:189` | `hh * 3600 + mm * 60 + ss => hh * 3601 + mm * 60 + ss` | `date_known_instants` (3 failing) |
| P11b | `date.rs:189` | `hh * 3600 + mm * 60 + ss => hh * 3600 + mm * 61 + ss` | `date_known_instants` (3 failing) |
| P11c | `date.rs:190` | `days * 86_400 + h => days * 86_400 + h + 1` | `date_known_instants` (4 failing) |
| P11d | `date.rs:90` | `let days = unix_secs / 86_400; => let days = unix_secs / 86_401;` | `date_every_day_1970_to_9999_follows_the_calendar` (3 failing) |
| P12 | `date.rs:178` | `Err(DateError::OutOfRange); // before 1970-01-01 => Err(DateError::Malformed); // before 1970-01-01` | `date_parser_refuses_impossible_and_inconsistent_dates` (1 failing) |
| P13a | `date.rs:125` | `!c.is_ascii_digit() => !c.is_ascii_alphanumeric()` | `date_parser_refuses_everything_but_the_preferred_format` (1 failing) |
| P13b | `date.rs:128` | `v = v * 10 + => v = v * 11 +` | `date_known_instants` (4 failing) |
| P14 | `date.rs:172` | `DateError::Malformed)? + 1; => DateError::Malformed)? + 0;` | `date_known_instants` (4 failing) |
| C01 | `chunked_out.rs:61` | `if data.is_empty() { => if false {` | `chunked_round_trip_seeded` (2 failing) |
| C02 | `chunked_out.rs:65` | `"{:x}" => "{:X}"` | `chunk_framing_is_size_crlf_data_crlf` (1 failing) |
| C03 | `chunked_out.rs:65` | `"{:x}" => "{:o}"` | `chunk_framing_is_size_crlf_data_crlf` (2 failing) |
| C04a | `chunked_out.rs:67` | `b"\r\n" => b"\n"` | `chunk_framing_is_size_crlf_data_crlf` (3 failing) |
| C04b | `chunked_out.rs:69` | `b"\r\n" => b"\n"` | `chunk_framing_is_size_crlf_data_crlf` (3 failing) |
| C04c | `chunked_out.rs:67` | `b"\r\n" => b"\r"` | `chunk_framing_is_size_crlf_data_crlf` (3 failing) |
| C04d | `chunked_out.rs:69` | `b"\r\n" => b"\r"` | `chunk_framing_is_size_crlf_data_crlf` (3 failing) |
| C05 | `chunked_out.rs:70` | `out.len() - before => out.len()` | `chunk_framing_is_size_crlf_data_crlf` (1 failing) |
| C06a | `chunked_out.rs:77` | `b"0\r\n\r\n" => b"0\r\n"` | `chunked_round_trip_seeded` (3 failing) |
| C06b | `chunked_out.rs:77` | `b"0\r\n\r\n" => b"0\r\n\r\n\r\n"` | `chunked_round_trip_seeded` (3 failing) |
| C08 | `chunked_out.rs:48` | `Version::Http11 => Framing::Chunked => Version::Http11 => Framing::CloseDelimited` | `framing_chunked_only_for_http11_requests` (1 failing) |
| C08b | `chunked_out.rs:49` | `Version::Http10 => Framing::CloseDelimited => Version::Http10 => Framing::Chunked` | `framing_chunked_only_for_http11_requests` (1 failing) |
| C09 | `chunked_out.rs:65` | `"{:x}", data.len() => "{:x}", data.len() + 1` | `chunk_framing_is_size_crlf_data_crlf` (3 failing) |
| C10 | `chunked_out.rs:62` | `return 0; => return 1;` | `empty_data_never_becomes_the_last_chunk` (1 failing) |
| C11 | `chunked_out.rs:68` | `out.extend_from_slice(data); => out.extend_from_slice(&data[..data.len() - 1]);` | `chunk_framing_is_size_crlf_data_crlf` (3 failing) |
| C07 | `chunked_out.rs:79` | `LAST.len() => 0` | `last_chunk_is_zero_crlf_crlf` (1 failing) |

## ROADMAP rows

- `resp.date`: the formatter and the strict parser are built and pinned (`crates/httpkit/tests/date.rs`:
  `date_known_instants`, `date_output_is_fixed_length_with_fixed_separators`,
  `date_every_day_1970_to_9999_follows_the_calendar`, `date_out_of_range_is_an_error`, `date_round_trip_seeded`,
  `date_parser_refuses_everything_but_the_preferred_format`, `date_parser_refuses_impossible_and_inconsistent_dates`;
  mutants D01 to D30, P01 to P14). Partly satisfied: the row's other half, that the writer emits `Date` on `2xx`, `3xx`
  and `4xx` when a time is supplied and never otherwise, needs the session.
- `resp.chunked`: the encoder and the framing choice are built and pinned (`crates/httpkit/tests/chunked_out.rs`:
  `chunk_framing_is_size_crlf_data_crlf`, `last_chunk_is_zero_crlf_crlf`, `empty_data_never_becomes_the_last_chunk`,
  `chunked_round_trip_seeded`, `framing_chunked_only_for_http11_requests`; mutants C01 to C11). Partly satisfied: no
  response uses it yet, so "writes `Transfer-Encoding: chunked`, closes for HTTP/1.0, never sends `Transfer-Encoding` to
  HTTP/1.0" is not observable at the session.
- `resp.length`, `resp.bodiless`: not satisfied; the module documents that the caller decides (no method or status is
  known here).
