# Evidence for the chunked decoder (`crates/httpkit/src/chunked.rs`)

Written 2026-12-05 with the decoder. Every rule below was read through the primarysource tools
(`rfc_read` of RFC 9112 sections 2.2, 5, 7.1, 7.1.1, 7.1.2, 7.1.3, 11.2; RFC 9110 sections 5.5, 5.6.2,
5.6.4, 6.5, 17.5; `rfc_errata` of RFC 9112, whose two verified errata do not touch these sections). The
decoder is not wired into `session.rs` or `request.rs` yet; these tests exercise it directly, so the rows
below are closed for the decoder, not for the request path.

## Tests

- `crates/httpkit/tests/chunked.rs`: 25 functional tests. Names start with the ROADMAP row id.
- `crates/httpkit/tests/hostile_chunked.rs`: 13 hostile tests (every single and double split of every fixture,
  byte-at-a-time, every prefix, 20 000 seeded mutations, every single-octet substitution, huge sizes, endless
  size line, endless extension, endless trailer, a million one-octet chunks, NUL/CR/LF smuggling shapes).
  `HTTPKIT_FUZZ_ITERATIONS` scales the seeded loop.

## Design choices that go beyond the RFC (and where the tests pin them)

- Lower-case hex digits are accepted: RFC 9112 section 7.1 paragraph 2 says `chunk-size = 1*HEXDIG`, and
  RFC 5234 section 2.3 (quoted by the verifier note of rejected erratum 7214) makes ABNF strings case
  insensitive. `smug_chunk_size_accepts_hex_digits_of_either_case_and_leading_zeros`.
- Whitespace after the size digits is refused unless an extension follows (`5 \r\n` is an error): section
  7.1.1 paragraph 2 puts BWS only before `;`, `=` and the names. `smug_chunk_size_refuses_everything_but_hex_digits`.
- obs-text inside a quoted-string extension value and in a trailer value is refused although the grammar
  (RFC 9110 sections 5.6.4 and 5.5) allows it; RFC 9110 section 5.5 paragraph 4 says to treat it as opaque, and
  the head parser of this crate refuses it too. `body_chunked_ext_quoted_string_octet_classes`,
  `body_chunked_trailer_uses_the_field_line_rules`.
- A bare LF (RFC 9112 section 2.2 paragraph 3 allows recognising it) and a bare CR (paragraph 4 requires
  rejecting or replacing it) are both refused everywhere in the framing; erratum 7633 asking for the same was
  rejected, so this is a policy, not a MUST. `smug_chunk_framing_*`.
- Limits are inclusive ("more than N is an error"): `*_is_inclusive` tests.
- `max_chunk_overhead` counts every octet that is not chunk data (size lines, extensions, CRLFs, trailer and
  final empty line), so it also bounds `max_chunk_ext_total` and `max_trailer_total` from above.

## Rows the decoder closes, and what justifies each

| Row | Tests | Mutants that make them fail |
|---|---|---|
| `body.te.chunked` (decoder half; `body.refused` is session work) | `chunked.rs::body_te_chunked_decodes_chunks_in_order`, `body_te_chunked_stops_at_the_final_empty_line`, `body_te_chunked_sink_receives_data_without_buffering`; `hostile_chunked.rs::body_te_chunked_valid_fixtures_decode_in_every_split` | M69, M74, M75, M76, M79, M81 |
| `body.chunked.ext` | `chunked.rs::body_chunked_ext_accepts_the_grammar_and_ignores_it`, `body_chunked_ext_refuses_what_the_grammar_does_not_allow`, `body_chunked_ext_quoted_string_octet_classes`, `body_chunked_ext_token_octet_classes`, `body_chunked_ext_total_is_bounded_with_an_inclusive_limit` | M24 to M28, M37 to M53, M85, M86 |
| `body.chunked.trailer` | `chunked.rs::body_chunked_trailer_fields_are_returned_separately`, `body_chunked_trailer_uses_the_field_line_rules`, `body_chunked_trailer_names_accept_every_tchar`; `hostile_chunked.rs::body_chunked_trailer_framing_fields_are_only_data` | M06 to M16, M54 to M65, M83 |
| `smug.chunk-size` | `chunked.rs::smug_chunk_size_accepts_hex_digits_of_either_case_and_leading_zeros`, `smug_chunk_size_refuses_everything_but_hex_digits`, `smug_chunk_size_overflow_is_an_error_not_a_wrap`, `smug_chunk_size_over_max_body_is_refused_before_any_data`, `smug_chunk_size_digit_values`; `hostile_chunked.rs::smug_chunk_size_huge_sizes_are_refused_without_reading_or_allocating` | M01 to M05, M33, M66, M67, M69, M70, M71, M73, M85 |
| `smug.chunk-framing` | `chunked.rs::smug_chunk_framing_requires_exactly_crlf_after_data`, `smug_chunk_framing_last_chunk_needs_the_empty_line`, `smug_chunk_framing_error_is_sticky`, `smug_chunk_framing_cr_and_lf_inside_extensions_are_refused`; `hostile_chunked.rs::smug_chunk_framing_nul_cr_lf_shapes_never_complete` | M19, M33 to M36, M61, M62, M77, M78, M82 |
| `hdr.chunk-ext-size` | `chunked.rs::hdr_chunk_ext_size_long_and_many_are_both_bounded`, `hdr_chunk_ext_size_size_line_limit_is_inclusive`, `body_chunked_ext_total_is_bounded_with_an_inclusive_limit`; `hostile_chunked.rs::hdr_chunk_ext_size_endless_extension_stops_at_the_limit`, `hdr_chunk_ext_size_endless_zeros_stop_at_the_line_limit` | M22 to M28, M72 |
| `hdr.trailer-size` | `chunked.rs::hdr_trailer_size_total_and_field_count_are_inclusive_limits`; `hostile_chunked.rs::hdr_trailer_size_endless_trailer_stops_at_the_limits` | M29 to M32, M54 |
| `hdr.chunk-count` | `chunked.rs::hdr_chunk_count_overhead_limit_is_inclusive`; `hostile_chunked.rs::hdr_chunk_count_a_million_one_octet_chunks_are_bounded`, `hdr_chunk_count_zero_chunks_end_the_body` | M20, M21, M70 |

Partly closed (the decoder half only; the rest is request-path or other-parser work): `smug.cr-only`
(chunk framing, extensions and trailers: `smug_chunk_framing_cr_and_lf_inside_extensions_are_refused`,
`body_chunked_trailer_uses_the_field_line_rules`, M19, M33 to M36, M61, M62), `hostile.truncate`
(`hostile_truncate_every_prefix_needs_more_or_errors`, M79, M62), `hostile.differential`
(`hostile_differential_every_split_of_every_fixture_is_identical`), `hostile.fuzz`
(`hostile_fuzz_seeded_mutations_are_split_independent`, `hostile_fuzz_exhaustive_single_octet_substitution`),
`hostile.alloc` (`smug_chunk_size_huge_sizes_are_refused_without_reading_or_allocating` asserts the output
`Vec` has capacity 0 after a huge size; the decoder allocates nothing from a size).

## The mutation sweep

Method: a copy of the worktree outside the repository, one one-expression mutation of `chunked.rs` at a time,
`cargo test --test chunked --test hostile_chunked` after each, the file restored from the original text. A
mutation that hung (M75, an endless loop in `feed_with`) was killed by hand and counts as caught by the
timeout and by `body_te_chunked_sink_receives_data_without_buffering`. The baseline passed before the first
mutant. The line column is the line in the committed `chunked.rs`.

**85 mutants: 83 killed, 2 survived (both equivalent, explained below), 0 not applied, 0 compile errors.**
One further mutant of a redundant `val.clear()` survived, and the redundant statement was deleted from the code
instead (the field-start clear stays, M83 is the mutant that removes it and is killed).

| Id | Where | What it guards | Mutation | Killing test |
|---|---|---|---|---|
| M01 | `chunked.rs:233` | hex: lower a-f to a-e | `b'a'..=b'f' => Some(b - b'a' + 10) -> b'a'..=b'e' => Some(b - b'a' + 10)` | `smug_chunk_size_accepts_hex_digits_of_either_case_and_leading_zeros` (+3 more) |
| M02 | `chunked.rs:234` | hex: upper A-F to A-E | `b'A'..=b'F' => Some(b - b'A' + 10) -> b'A'..=b'E' => Some(b - b'A' + 10)` | `smug_chunk_size_accepts_hex_digits_of_either_case_and_leading_zeros` (+1 more) |
| M03 | `chunked.rs:232` | hex: digits 0-9 to 1-9 | `b'0'..=b'9' => Some(b - b'0') -> b'1'..=b'9' => Some(b - b'0')` | `hdr_trailer_size_total_and_field_count_are_inclusive_limits` (+28 more) |
| M04 | `chunked.rs:233` | hex: lower value off by one | `Some(b - b'a' + 10) -> Some(b - b'a' + 11)` | `smug_chunk_size_accepts_hex_digits_of_either_case_and_leading_zeros` (+5 more) |
| M05 | `chunked.rs:234` | hex: upper value off by one | `Some(b - b'A' + 10) -> Some(b - b'A' + 9)` | `smug_chunk_size_digit_values` (+3 more) |
| M06 | `chunked.rs:244` | tchar: drop ~ (in the tchar list) | `\| b'\|' \| b'~' -> \| b'\|'` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M07 | `chunked.rs:244` | tchar: a-z to a-y | `b'a'..=b'z' \| b'A'..=b'Z' ) -> b'a'..=b'y' \| b'A'..=b'Z' )` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+4 more) |
| M08 | `chunked.rs:244` | tchar: A-Z to A-Y | `b'a'..=b'z' \| b'A'..=b'Z' ) -> b'a'..=b'z' \| b'A'..=b'Y' )` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+4 more) |
| M09 | `chunked.rs:244` | tchar: 0-9 to 0-8 | `\| b'~' \| b'0'..=b'9' \| -> \| b'~' \| b'0'..=b'8' \|` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M10 | `chunked.rs:243` | tchar: drop ! | `b'!' \| b'#' -> b'#'` | `body_chunked_trailer_names_accept_every_tchar` (+2 more) |
| M11 | `chunked.rs:243` | tchar: drop ' | `b'\'' \| b'*' -> b'*'` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M12 | `chunked.rs:243` | tchar: drop ` | `b'_' \| b'`' -> b'_'` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M13 | `chunked.rs:249` | is_ws: HTAB dropped | `b == b' ' \|\| b == b'\t' -> b == b' '` | `body_chunked_ext_quoted_string_octet_classes` (+5 more) |
| M14 | `chunked.rs:249` | is_ws: SP dropped | `b == b' ' \|\| b == b'\t' -> b == b'\t'` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+11 more) |
| M15 | `chunked.rs:253` | is_vchar: lower bound | `matches!(b, 0x21..=0x7E) -> matches!(b, 0x22..=0x7E)` | `body_chunked_ext_quoted_string_octet_classes` (+1 more) |
| M16 | `chunked.rs:253` | is_vchar: DEL accepted | `matches!(b, 0x21..=0x7E) -> matches!(b, 0x21..=0x7F)` | `body_chunked_ext_quoted_string_octet_classes` (+1 more) |
| M17 | `chunked.rs:253` | is_vchar: SP accepted | `matches!(b, 0x21..=0x7E) -> matches!(b, 0x20..=0x7E)` | survivor: Equivalent. `is_vchar` is only ever called after `is_ws` has had its chance (`TrailerOws`: `is_ws` arm first; `TrailerValue` and `ExtQuotedPair`: `is_ws(b) || is_vchar(b)`), so accepting SP in `is_vchar` changes no outcome. |
| M18 | `chunked.rs:253` | is_vchar: ~ dropped | `matches!(b, 0x21..=0x7E) -> matches!(b, 0x21..=0x7D)` | `body_chunked_ext_quoted_string_octet_classes` (+1 more) |
| M19 | `chunked.rs:258` | unexpected: LF no longer classed bare LF | `if b == b'\n' { ChunkedError::BareLf -> if b == b'\r' { ChunkedError::BareLf` | `body_chunked_trailer_uses_the_field_line_rules` (+8 more) |
| M20 | `chunked.rs:405` | overhead limit > to >= | `self.overhead > self.limits.max_chunk_overhead -> self.overhead >= self.limits.max_chunk_overhead` | `hdr_chunk_count_overhead_limit_is_inclusive` (+1 more) |
| M21 | `chunked.rs:404` | overhead never counted | `self.overhead += 1; -> self.overhead += 0;` | `hdr_chunk_count_overhead_limit_is_inclusive` (+1 more) |
| M22 | `chunked.rs:423` | size line limit > to >= | `self.line_len > self.limits.max_size_line -> self.line_len >= self.limits.max_size_line` | `hdr_chunk_ext_size_size_line_limit_is_inclusive` (+1 more) |
| M23 | `chunked.rs:421` | size line length counts the CR | `if in_size_line && b != b'\r' { -> if in_size_line {` | `hdr_chunk_ext_size_size_line_limit_is_inclusive` |
| M24 | `chunked.rs:395` | ext total limit > to >= | `self.ext_total > self.limits.max_chunk_ext_total -> self.ext_total >= self.limits.max_chunk_ext_total` | `body_chunked_ext_total_is_bounded_with_an_inclusive_limit` (+2 more) |
| M25 | `chunked.rs:428` | ext total counts the CR | `if in_ext && b != b'\r' { -> if in_ext {` | `hdr_chunk_ext_size_long_and_many_are_both_bounded` (+1 more) |
| M26 | `chunked.rs:427` | ext total counts the hex digits | `!matches!(self.state, State::SizeFirst \| State::SizeDigits) -> !matches!(self.state, State::SizeFirst)` | `body_chunked_ext_total_is_bounded_with_an_inclusive_limit` (+2 more) |
| M27 | `chunked.rs:469` | ext total misses the first ; | `b';' => { self.count_ext()?; -> b';' => {` | `hdr_chunk_ext_size_long_and_many_are_both_bounded` (+2 more) |
| M28 | `chunked.rs:473` | ext total misses BWS after the digits | `b' ' \| b'\t' => { self.count_ext()?; -> b' ' \| b'\t' => {` | `body_chunked_ext_total_is_bounded_with_an_inclusive_limit` |
| M29 | `chunked.rs:438` | trailer total limit > to >= | `self.trailer_total > self.limits.max_trailer_total -> self.trailer_total >= self.limits.max_trailer_total` | `hdr_trailer_size_total_and_field_count_are_inclusive_limits` |
| M30 | `chunked.rs:432` | trailer total counts the final empty line | `State::TrailerStart => b != b'\r', -> State::TrailerStart => true,` | `hdr_trailer_size_total_and_field_count_are_inclusive_limits` |
| M31 | `chunked.rs:433` | trailer total misses the LF of a field line | `State::TrailerName \| State::TrailerOws \| State::TrailerValue \| Stat... -> State::TrailerName \| State::TrailerOws \| State::TrailerValue => true,` | `hdr_trailer_size_total_and_field_count_are_inclusive_limits` (+1 more) |
| M32 | `chunked.rs:595` | trailer field limit > to >= | `self.trailer_count > self.limits.max_trailer_fields -> self.trailer_count >= self.limits.max_trailer_fields` | `hdr_trailer_size_total_and_field_count_are_inclusive_limits` (+1 more) |
| M33 | `chunked.rs:480` | bare LF ends a size line | `b'\r' => self.state = State::SizeLf, _ => return Err(unexpected(b, ... -> b'\r' \| b'\n' => self.state = State::SizeLf, _ => return Err(unexpe...` | `smug_chunk_framing_requires_exactly_crlf_after_data` (+1 more) |
| M34 | `chunked.rs:492` | size line CR needs no LF | `State::SizeLf => { if b != b'\n' { -> State::SizeLf => { if false {` | `smug_chunk_framing_cr_and_lf_inside_extensions_are_refused` (+1 more) |
| M35 | `chunked.rs:499` | bare LF accepted after chunk data | `b'\r' => self.state = State::DataLf, -> b'\r' \| b'\n' => self.state = State::DataLf,` | `smug_chunk_framing_requires_exactly_crlf_after_data` |
| M36 | `chunked.rs:502` | data CR needs no LF | `State::DataLf => { if b != b'\n' { -> State::DataLf => { if false {` | `smug_chunk_framing_requires_exactly_crlf_after_data` (+1 more) |
| M37 | `chunked.rs:522` | = allowed without a preceding name | `b'=' if eq_ok => self.state = State::ExtValBws, -> b'=' => self.state = State::ExtValBws,` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` |
| M38 | `chunked.rs:523` | BWS allowed before CRLF | `b'\r' if !ws => self.state = State::SizeLf, -> b'\r' => self.state = State::SizeLf,` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` (+5 more) |
| M39 | `chunked.rs:519` | BWS run forgets it saw whitespace | `self.state = State::ExtSep { ws: true, eq_ok }; -> self.state = State::ExtSep { ws: false, eq_ok };` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` |
| M40 | `chunked.rs:534` | name then BWS then = refused | `State::ExtSep { ws: true, eq_ok: true, }; -> State::ExtSep { ws: true, eq_ok: false, };` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M41 | `chunked.rs:552` | token value then BWS then = accepted | `b' ' \| b'\t' => { self.state = State::ExtSep { ws: true, eq_ok: false, -> b' ' \| b'\t' => { self.state = State::ExtSep { ws: true, eq_ok: true,` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` |
| M42 | `chunked.rs:564` | quoted value then = accepted | `State::ExtSep { ws: false, eq_ok: false, -> State::ExtSep { ws: false, eq_ok: true,` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` |
| M43 | `chunked.rs:571` | qdtext: DEL accepted | `b'\t' \| b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7E => {} -> b'\t' \| b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7F => {}` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` (+1 more) |
| M44 | `chunked.rs:571` | qdtext: HTAB refused | `b'\t' \| b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7E => {} -> b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7E => {}` | `body_chunked_ext_quoted_string_octet_classes` |
| M45 | `chunked.rs:571` | qdtext: ! refused | `b'\t' \| b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7E => {} -> b'\t' \| b' ' \| 0x23..=0x5B \| 0x5D..=0x7E => {}` | `body_chunked_ext_quoted_string_octet_classes` |
| M46 | `chunked.rs:571` | qdtext: obs-text accepted | `b'\t' \| b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7E => {} -> b'\t' \| b' ' \| 0x21 \| 0x23..=0x5B \| 0x5D..=0x7E \| 0x80..=0xFF => {}` | `body_chunked_ext_quoted_string_octet_classes` (+1 more) |
| M47 | `chunked.rs:575` | quoted-pair: SP/HTAB refused | `if is_ws(b) \|\| is_vchar(b) { self.state = State::ExtValQuoted; -> if is_vchar(b) { self.state = State::ExtValQuoted;` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+1 more) |
| M48 | `chunked.rs:575` | quoted-pair: obs-text accepted | `if is_ws(b) \|\| is_vchar(b) { self.state = State::ExtValQuoted; -> if is_ws(b) \|\| is_vchar(b) \|\| b >= 0x80 { self.state = State::ExtVa...` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` (+1 more) |
| M49 | `chunked.rs:547` | quoted-string opening quote refused | `b'"' => self.state = State::ExtValQuoted, -> (removed)` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+4 more) |
| M50 | `chunked.rs:526` | BWS after ; refused | `State::ExtNameBws => match b { _ if is_ws(b) => {} -> State::ExtNameBws => match b { _ if false => {}` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M51 | `chunked.rs:544` | BWS after = refused | `State::ExtValBws => match b { _ if is_ws(b) => {} -> State::ExtValBws => match b { _ if false => {}` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+2 more) |
| M52 | `chunked.rs:540` | name directly followed by CRLF refused | `b'=' => self.state = State::ExtValBws, b'\r' => self.state = State:... -> b'=' => self.state = State::ExtValBws,` | `body_chunked_ext_token_octet_classes` (+7 more) |
| M53 | `chunked.rs:558` | token value directly followed by CRLF refused | `b';' => self.state = State::ExtNameBws, b'\r' => self.state = State... -> b';' => self.state = State::ExtNameBws, _ => return Err(unexpected(...` | `body_chunked_ext_token_octet_classes` (+4 more) |
| M54 | `chunked.rs:594` | trailer fields never counted | `self.trailer_count += 1; -> (removed)` | `hdr_trailer_size_total_and_field_count_are_inclusive_limits` |
| M55 | `chunked.rs:609` | whitespace before colon accepted | `} else if b == b':' { self.state = State::TrailerOws; -> } else if b == b':' \|\| is_ws(b) { self.state = State::TrailerOws;` | `body_chunked_trailer_names_accept_every_tchar` (+2 more) |
| M56 | `chunked.rs:615` | OWS after colon refused | `State::TrailerOws => { if is_ws(b) { -> State::TrailerOws => { if false {` | `body_chunked_trailer_uses_the_field_line_rules` (+9 more) |
| M57 | `chunked.rs:619` | value start: obs-text accepted | `} else if is_vchar(b) { self.val.push(char::from(b)); self.state = ... -> } else if is_vchar(b) \|\| b >= 0x80 { self.val.push(char::from(b)); ...` | `body_chunked_trailer_uses_the_field_line_rules` |
| M58 | `chunked.rs:627` | value: DEL accepted | `if is_ws(b) \|\| is_vchar(b) { self.val.push(char::from(b)); -> if is_ws(b) \|\| is_vchar(b) \|\| b == 0x7f { self.val.push(char::from(...` | `body_chunked_trailer_uses_the_field_line_rules` |
| M59 | `chunked.rs:627` | value: NUL accepted | `if is_ws(b) \|\| is_vchar(b) { self.val.push(char::from(b)); -> if is_ws(b) \|\| is_vchar(b) \|\| b == 0 { self.val.push(char::from(b));` | `body_chunked_trailer_uses_the_field_line_rules` (+2 more) |
| M60 | `chunked.rs:627` | value: SP/HTAB refused | `if is_ws(b) \|\| is_vchar(b) { self.val.push(char::from(b)); -> if is_vchar(b) { self.val.push(char::from(b));` | `body_chunked_trailer_uses_the_field_line_rules` (+3 more) |
| M61 | `chunked.rs:635` | field line CR needs no LF | `State::TrailerLf => { if b != b'\n' { -> State::TrailerLf => { if false {` | `body_chunked_trailer_uses_the_field_line_rules` (+1 more) |
| M62 | `chunked.rs:646` | final CR needs no LF | `State::FinalLf => { if b != b'\n' { -> State::FinalLf => { if false {` | `smug_chunk_framing_last_chunk_needs_the_empty_line` (+2 more) |
| M63 | `chunked.rs:639` | value trim: HTAB kept | `trim_end_matches([' ', '\t']) -> trim_end_matches([' '])` | `body_chunked_trailer_fields_are_returned_separately` |
| M64 | `chunked.rs:639` | value trim: SP kept | `trim_end_matches([' ', '\t']) -> trim_end_matches(['\t'])` | `body_chunked_trailer_fields_are_returned_separately` |
| M65 | `chunked.rs:639` | value not trimmed | `.trim_end_matches([' ', '\t']) -> (removed)` | `body_chunked_trailer_fields_are_returned_separately` |
| M66 | `chunked.rs:660` | overflow of the multiply becomes 0 | `.checked_mul(16) -> .checked_mul(16).or(Some(0))` | `smug_chunk_size_overflow_is_an_error_not_a_wrap` (+2 more) |
| M67 | `chunked.rs:660` | radix 8 | `.checked_mul(16) -> .checked_mul(8)` | `hdr_chunk_count_overhead_limit_is_inclusive` (+5 more) |
| M68 | `chunked.rs:661` | add checked to wrapping | `.and_then(\|v\| v.checked_add(u64::from(d))) -> .map(\|v\| v.wrapping_add(u64::from(d)))` | survivor: Equivalent. `checked_mul(16)` succeeding means the product is a multiple of 16 no larger than `u64::MAX`, i.e. at most `0xFFFF_FFFF_FFFF_FFF0`; adding a digit of at most 15 cannot overflow, so `checked_add` and `wrapping_add` agree on every reachable input. The checked form is kept so the proof is local. |
| M69 | `chunked.rs:672` | zero size no longer last-chunk | `if size == 0 { self.state = State::TrailerStart; -> if size == 1 { self.state = State::TrailerStart;` | `body_chunked_ext_quoted_string_octet_classes` (+25 more) |
| M70 | `chunked.rs:677` | body limit > to >= | `size > self.limits.max_body - self.declared -> size >= self.limits.max_body - self.declared` | `smug_chunk_size_over_max_body_is_refused_before_any_data` (+2 more) |
| M71 | `chunked.rs:680` | declared total not accumulated | `self.declared += size; -> self.declared += 0;` | `smug_chunk_size_over_max_body_is_refused_before_any_data` (+1 more) |
| M72 | `chunked.rs:671` | line length not reset per line | `self.line_len = 0; if size == 0 -> if size == 0` | `hdr_chunk_ext_size_size_line_limit_is_inclusive` (+1 more) |
| M73 | `chunked.rs:670` | size value not reset per line | `self.value = 0; self.line_len = 0; -> self.line_len = 0;` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+17 more) |
| M74 | `chunked.rs:327` | decoded count not kept | `self.decoded += took; -> self.decoded += 0;` | `body_te_chunked_sink_receives_data_without_buffering` |
| M75 | `chunked.rs:328` | data end detected one octet late | `let left = left - took; self.state = if left == 0 { -> let left = left - took; self.state = if left == 1 {` | `body_te_chunked_sink_receives_data_without_buffering` |
| M76 | `chunked.rs:320` | input after Done is consumed | `while i < input.len() && self.state != State::Done { -> while i < input.len() {` | `body_te_chunked_stops_at_the_final_empty_line` (+4 more) |
| M77 | `chunked.rs:316` | failure not sticky (guard removed) | `if let Some(e) = self.failed { return Err(e); } -> (removed)` | `smug_chunk_size_over_max_body_is_refused_before_any_data` (+1 more) |
| M78 | `chunked.rs:339` | failure not recorded | `self.failed = Some(e); -> (removed)` | `smug_chunk_framing_error_is_sticky` (+1 more) |
| M79 | `chunked.rs:359` | finish accepts a truncated body | `(None, State::Done) => Ok(()), (None, _) => Err(ChunkedError::Trunc... -> (None, _) => Ok(()),` | `smug_chunk_framing_last_chunk_needs_the_empty_line` (+2 more) |
| M80 | `chunked.rs:120` | is_limit omits BodyTooLarge | `Self::BodyTooLarge \| Self::SizeLineTooLong -> Self::SizeLineTooLong` | `errors_display_and_classify` |
| M81 | `chunked.rs:323` | data take ignores the chunk size | `l.min(avail) -> avail` | `body_chunked_ext_quoted_string_octet_classes` (+23 more) |
| M82 | `chunked.rs:592` | final CR completes without LF | `State::FinalLf; } else if is_tchar(b) { -> State::Done; } else if is_tchar(b) {` | `body_chunked_ext_accepts_the_grammar_and_ignores_it` (+12 more) |
| M83 | `chunked.rs:598` | name/val not cleared at field start | `self.name.clear(); self.val.clear(); -> (removed)` | `body_chunked_trailer_uses_the_field_line_rules` (+1 more) |
| M85 | `chunked.rs:460` | after first digit stay at SizeFirst | `let d = hex_value(b).ok_or(unexpected(b, E::ChunkSizeSyntax))?; sel... -> let d = hex_value(b).ok_or(unexpected(b, E::ChunkSizeSyntax))?; sel...` | `body_chunked_ext_quoted_string_octet_classes` (+31 more) |
| M86 | `chunked.rs:473` | BWS directly after digits not remembered | `b' ' \| b'\t' => { self.count_ext()?; self.state = State::ExtSep { w... -> b' ' \| b'\t' => { self.count_ext()?; self.state = State::ExtSep { w...` | `body_chunked_ext_refuses_what_the_grammar_does_not_allow` (+3 more) |


## Survivors

- **M17** (`is_vchar` also accepts SP): equivalent. `is_vchar` is only called after `is_ws` has had its chance
  (`TrailerOws` tests `is_ws` first; `TrailerValue` and `ExtQuotedPair` test `is_ws(b) || is_vchar(b)`), so no
  input reaches `is_vchar` with a SP that would then be treated differently.
- **M68** (`checked_add` to `wrapping_add` in `push_digit`): equivalent. `checked_mul(16)` succeeding means the
  product is a multiple of 16 no larger than `u64::MAX`, so at most `0xFFFF_FFFF_FFFF_FFF0`; adding a digit of at
  most 15 cannot overflow. The checked form stays so the argument is local to the line.

## Not verified

- RFC 9112 section 7.1 paragraph 6 (the chunked coding defines no parameters; their presence SHOULD be an
  error) is about the `Transfer-Encoding` and `TE` field values, which this decoder never sees. It belongs to the
  request-head work (`body.te.reject`, `smug.te-obfuscation`).
- RFC 9110 section 5.4 paragraph 2 (cited by ROADMAP row `hdr.trailer-size`) was not read for this change; the
  trailer limits were derived from RFC 9110 section 17.5 paragraphs 3 and 4 and RFC 9112 section 7.1.1 paragraph 4.
- The choice of status code for each limit error (`ChunkedError::is_limit` separates the size class from the
  syntax class) is left to the integration; RFC 9112 section 7.1.1 paragraph 4 only says "an appropriate 4xx".
- Nothing here exercises the decoder behind a `Session`; the "no byte after the body is parsed as a request"
  property is shown only as `consumed == length of the chunked body` (`body_te_chunked_valid_fixtures_decode_in_every_split`).
