# Evidence for the `target.*`, `res.*`, `resp.*` and related rows

Written 2026-12-13 against `src/` as of `c28274b` plus the changes named below. `ROADMAP.md` was not edited; the verdicts
are a recommendation for whoever flips the rows. RFC text read for this work, through the `rfc_*` tools: RFC 9110 5.6.1,
8.3, 8.6, 9.3.2, 10.1.4, 14 (all of it), 15.3.7, 15.5.5, 15.5.6, 15.5.17, 17.3, 17.15 and its errata; RFC 9112 2, 3,
3.2, 4, 6, 7, 11.1 and its errata; RFC 3986 2.1, 5.2.4 and the errata on 5.2.4.

## Source changes

- `sandbox.rs`: `PathProfile` (`Portable` default, `Posix`, `Windows`), `sanitize_path_with`, `Alias` and
  `PathProfile::defends`. `sanitize_path` is `sanitize_path_with(.., Portable)` and accepts what it accepted before.
- `range.rs`: an int-range whose two numerals both exceed 64 bits and are in the wrong order was answered `416` (both
  saturated and looked equal). It is now invalid and ignored.
- `response.rs`: the writer refuses `Content-Length` together with `Transfer-Encoding`.

## Verdict per row

Tests are in `crates/httpkit/tests/rows_*.rs`.

| Row | Verdict | Tests | Mutants | Notes |
|---|---|---|---|---|
| `target.dots` | claimable | `target_dots_*` | RD1-RD4 | The oracle is RFC 3986 5.2.4 steps A to E, run over every path of up to four segments of dot spellings. |
| `target.alias` | claimable | `target_alias_*` | RA1-RA5 | Case collisions and 8.3 short names are not refused; the caller is told, in the `sandbox` module documentation and by `PathProfile::defends`. |
| `target.profile` | not claimable | `target_profile_*` | RP1-RP3 | The row asks for the choice in `Config`, which is exhaustively constructible, so it cannot gain a field in 0.1.x. `Posix` also refuses dot segments, bad or second-level escapes, non-ASCII and the size limits, which "NUL and `/` tricks only" does not say. |
| `res.range.parse` | not claimable | `res_range_parse_*` | RG1-RG3, RG6, RG7 | One numeral over 64 bits saturates (`416`, or a clamped `206`), as `res.range.single` requires; this row says "ignore the header". One of the two sentences has to change. |
| `res.range.multi` | claimable | `res_range_multi_*` | RG4, RG5 | |
| `res.range.dos` | not claimable | `res_range_dos_*` | RG4, RG5 | Behaviour built and tested. The row names `Limits::max_ranges`; `Limits` cannot gain a field in 0.1.x. Evaluation allocates nothing, which no safe test can observe. |
| `hdr.range-count` | not claimable | `hdr_range_count_*` | none | `Limits::max_ranges`, as above. The field limits do apply. |
| `res.not-found` | claimable | `res_not_found_*` | RN1, RN2 | The stated rule: every sandbox failure is `400` and close. |
| `res.dirs` | not claimable | `res_dirs_*` (one ignored) | | `/dir/` is `400`, not `404`. Needs `session.rs`. |
| `res.content-type` | not claimable | `res_content_type_*` (one ignored) | RC1-RC3 | A content type the writer refuses gives a `500` with `Content-Length: 0` followed by the file, on a connection left open. Needs `session.rs`. |
| `res.methods` | claimable | `res_methods_*` | RM1-RM3 | |
| `resp.writer` | not claimable | `resp_writer_*` | RW1, RW2 | `session.rs` writes `100 Continue` and the fallback `500` as literals, not through the writer. |
| `resp.length` | held | `resp_length_*` | RL1 | Everything holds except one reading: `HEAD` with `Range` states the whole length, while `GET` with the same `Range` sends a part. RFC 9110 14.2 paragraph 4 requires `Range` to be ignored for `HEAD`; 8.6 paragraph 6 speaks of "the same request" made with `GET`. The `[ok]` range tests pin the whole length. |
| `resp.bodiless` | claimable | `resp_bodiless_*` | RB1-RB4 | The crate cannot emit `204`, or any `1xx` but `100`. |
| `resp.no-echo` | claimable | `resp_no_echo_*` | RE1-RE3 | Shown as: two requests that differ only in the marked text get byte-identical error responses. |
| `resp.version` | claimable | `resp_version_*` | RV1, RV2 | No downgrade is configurable. |
| `smug.te-obfuscation` | not claimable | `smug_te_obfuscation_*` (one ignored) | RT1-RT3 | Every listed variant has its answer. The general clause fails: `gzip x, chunked` is `501`, not `400`, because members before `chunked` are not parsed. Needs `request.rs` and `body.rs`. |
| `msg.octets` | not claimable | | | `request.rs` takes a `str` view of the whole head before splitting it into lines. |
| `hostile.panic` | not claimable | | | The manifest does not deny the lints. `cargo clippy -p httpkit --lib` with `unwrap_used`, `expect_used`, `indexing_slicing`, `arithmetic_side_effects` and `panic` warns 170 times (93 arithmetic, 77 indexing or slicing, no `unwrap`, `expect` or `panic`): `date.rs` 40, `cond.rs` 34, `session.rs` 25, `client.rs` 19, `chunked.rs` 18, `request.rs` 18, `sandbox.rs` 9, `range.rs` 4, `provider.rs` 2, `chunked_out.rs` 1. |

## Changes needed in files this work did not edit

Applied together to a scratch copy, they passed the whole suite and the three ignored tests, after one change to an
existing test: `hostile_smuggling.rs::target_abuse_is_never_served_and_never_reaches_the_file_system` pins `/x/` at
`400`, so `res.dirs` moves that case to `404`.

- `res.dirs`, `session.rs::respond`: build the keep-alive field first; on a sandbox failure, if the path is one `/` after
  a path of two or more octets that sanitises, answer `404` as for a missing file, else `400` as now.
- `res.content-type` and `resp.writer`, `session.rs::queue`: when `encode_status_head` fails, build the `500` with
  `encode_status_head`, drop the file body and set `close_after`.
- `resp.writer`, `session.rs::accept`: build `100 Continue` with `encode_status_head` (needs `StatusLine::CONTINUE` in
  `response.rs`).
- `msg.octets`, `request.rs::parse_unframed`: split the head at CR LF as octets and convert each line by itself. No
  behaviour test can tell the two apart, so closing the row also needs a test that reads the source.
- `smug.te-obfuscation`, `body.rs` and `request.rs`: split `Transfer-Encoding` at commas outside quoted strings and
  require every member to match `transfer-coding` of RFC 9110 10.1.4.

## Edge seen, not changed

Two empty lines before `HEAD` are refused with a `400` that has content: the refusal is made before a request line has
been read.

## Mutation runs

Each in a copy of the worktree outside the repository with its own target directory, one change at a time, restored after,
after a passing baseline. "Killed" names the first failing tests.

| Id | File | Result |
|---|---|---|
| RD1 | `sandbox.rs` | killed: `target_profile_posix_still_refuses_nul_and_slash_tricks`, `target_dots_a_path_the_algorithm_would_change_is_refused_under_every_profile` |
| RD2 | `sandbox.rs` | killed: `target_profile_posix_still_refuses_nul_and_slash_tricks`, `target_dots_a_path_the_algorithm_would_change_is_refused_under_every_profile` |
| RD3 | `sandbox.rs` | killed: `target_profile_posix_accepts_what_only_windows_would_refuse` |
| RD4 | `session.rs` | killed: `target_dots_the_session_answers_400_and_never_looks_the_file_up` |
| RA1 | `sandbox.rs` | killed: `target_alias_each_profile_refuses_exactly_what_it_says_it_defends`, `target_alias_the_table_of_which_profile_defends_which` |
| RA2 | `sandbox.rs` | killed: `target_alias_the_table_of_which_profile_defends_which`, `target_alias_each_profile_refuses_exactly_what_it_says_it_defends` |
| RA3 | `sandbox.rs` | killed: `target_alias_each_profile_refuses_exactly_what_it_says_it_defends`, `target_alias_the_table_of_which_profile_defends_which` |
| RA4 | `sandbox.rs` | killed: `target_alias_each_profile_refuses_exactly_what_it_says_it_defends`, `target_profile_posix_still_refuses_nul_and_slash_tricks` |
| RA5 | `sandbox.rs` | killed: `target_profile_posix_accepts_what_only_windows_would_refuse`, `target_alias_each_profile_refuses_exactly_what_it_says_it_defends` |
| RP1 | `sandbox.rs` | killed: `target_alias_the_table_of_which_profile_defends_which`, `target_profile_posix_accepts_what_only_windows_would_refuse` |
| RP2 | `sandbox.rs` | killed: `target_profile_posix_accepts_what_only_windows_would_refuse` |
| RP3 | `sandbox.rs` | killed: `target_profile_posix_accepts_what_only_windows_would_refuse` |
| RG1 | `range.rs` | killed: `res_range_parse_numerals_past_u64_keep_their_order` |
| RG2 | `range.rs` | survived the first run (no case had a zero-padded first position below a shorter last position); `bytes=004-5` was added and it is killed by `res_range_parse_numerals_past_u64_keep_their_order` |
| RG3 | `range.rs` | killed: `res_range_parse_numerals_past_u64_keep_their_order` |
| RG4 | `range.rs` | killed: `res_range_multi_more_than_one_range_is_the_whole_file_with_200`, `res_range_dos_overlapping_and_disordered_sets_cost_one_copy_of_the_file` |
| RG5 | `range.rs` | killed: `res_range_multi_more_than_one_range_is_the_whole_file_with_200`, `res_range_dos_overlapping_and_disordered_sets_cost_one_copy_of_the_file` |
| RG6 | `range.rs` | killed: `res_range_parse_the_three_forms_with_optional_whitespace_after_the_equals_sign` |
| RG7 | `session.rs` | killed: `res_range_parse_what_is_not_understood_is_ignored_never_an_error` |
| RN1 | `session.rs` | killed: `res_not_found_every_missing_resource_gets_the_same_404` |
| RN2 | `session.rs` | killed: `res_not_found_every_sandbox_failure_gets_the_same_400` |
| RM1 | `session.rs` | killed: `res_methods_known_methods_are_405_with_allow_and_nothing_is_executed` |
| RM2 | `request.rs` | killed: `res_methods_known_methods_are_405_with_allow_and_nothing_is_executed` |
| RM3 | `request.rs` | killed: `res_methods_an_unknown_token_is_501_and_nothing_is_executed` |
| RB1 | `session.rs` | killed: `resp_bodiless_head_and_304_end_at_the_empty_line_and_the_file_is_never_read`, `resp_length_head_states_the_length_get_would_send` |
| RB2 | `session.rs` | killed: `resp_length_head_states_the_length_get_would_send`, `resp_bodiless_a_head_refused_by_the_parser_or_the_provider_has_no_content` |
| RB3 | `session.rs` | killed: `resp_bodiless_head_and_304_end_at_the_empty_line_and_the_file_is_never_read` |
| RB4 | `session.rs` | killed: `resp_bodiless_100_continue_is_a_head_and_nothing_else` |
| RE1 | `session.rs` | killed: `resp_no_echo_error_responses_are_the_same_whatever_the_request_said` |
| RE2 | `session.rs` | killed: `resp_no_echo_error_responses_are_the_same_whatever_the_request_said` |
| RE3 | `session.rs` | killed: `resp_no_echo_a_provider_error_text_is_not_sent_either` |
| RV1 | `response.rs` | killed: `resp_version_every_response_says_http_1_1`, `resp_writer_status_lines_are_the_crates_own_and_in_range` |
| RV2 | `session.rs` | killed: `resp_bodiless_100_continue_is_a_head_and_nothing_else`, `resp_version_every_response_says_http_1_1` |
| RW1 | `response.rs` | killed: `resp_writer_never_sends_content_length_with_transfer_encoding` |
| RW2 | `response.rs` | killed: `resp_writer_never_sends_content_length_with_transfer_encoding` |
| RL1 | `session.rs` | killed: `resp_length_every_response_with_content_states_its_length`, `resp_length_head_states_the_length_get_would_send` |
| RC1 | `session.rs` | killed: `res_content_type_comes_from_the_callers_map`, `res_content_type_a_value_with_bad_octets_never_reaches_the_wire` |
| RC2 | `session.rs` | killed: `res_content_type_defaults_to_octet_stream_whatever_the_extension` |
| RC3 | `response.rs` | killed: `res_content_type_a_value_with_bad_octets_never_reaches_the_wire` |
| RT1 | `request.rs` | killed: `smug_te_obfuscation_every_listed_variant_has_one_answer` |
| RT2 | `request.rs` | killed: `smug_te_obfuscation_every_listed_variant_has_one_answer` |
| RT3 | `body.rs` | killed: `smug_te_obfuscation_every_listed_variant_has_one_answer` |

What each changes:

- RD1-RD3: drop the `.` test, the `..` test, the all-dots test. RD4: the session's sandbox refusal answers `404`.
- RA1-RA3: each arm of `defends`. RA4: non-ASCII accepted. RA5: `:` refused under the wrong profile.
- RP1: `Posix` applies the Windows rules. RP2, RP3: the encoded backslash and device names refused under `Posix` too.
- RG1-RG3: the numeral comparison. RG4: several ranges answer `416`. RG5: the first of several ranges is served. RG6: a
  tab after `=` is not trimmed. RG7: two `Range` lines are not ignored.
- RN1, RN2: the `404` closes; the sandbox `400` closes only when the request asked. RM1-RM3: the `Allow` value, `TRACE`
  forgotten, an unknown token `405`.
- RB1-RB4: a body on `HEAD`, on a `HEAD` error, on `304`, after `100 Continue`. RE1-RE3: the path or the provider's error
  text in a response field. RV1, RV2: `HTTP/1.0` in the status line. RW1, RW2: the framing check removed or made case
  sensitive. RL1: `Content-Length` off by one. RC1-RC3: the caller's map ignored, another default, values unchecked.
- RT1-RT3: empty list members kept, the coding name compared with case, any name starting `chunked` accepted.
