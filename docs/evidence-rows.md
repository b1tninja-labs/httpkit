# Evidence for the rows that `evidence.md` held back

Written 2026-12-05. These rows were `[open]` in `docs/evidence.md` ("Rows the code partly satisfies") because a shape the
row lists was missing from the corpus or no mutation had been shown to be caught. This file records the corpus that was
added, the one code change it forced, and the mutation sweep. `ROADMAP.md` was not edited; the verdicts below are a
recommendation for whoever flips the rows.

Every RFC statement in the tests was read through `rfc_read` on 2026-12-05: RFC 9112 sections 2.2, 2.3, 3 (paragraphs 1
to 5), 3.1, 3.2 to 3.2.4, 9.3, 6.3 paragraph 8; RFC 9110 sections 15.5.15, 15.6.6, 9.3.2 paragraph 1.

## Where the tests are

All new tests are in `crates/httpkit/tests/hostile_rows.rs` (ten tests). Each case is fed after a complete request in one
connection and followed by a hidden second request (`GET /x`). A refused case is checked three ways: the session answers
exactly one response with the expected status and `Connection: close` and no `Location`; the same input cut at every byte
gives the identical output; `parse_head` on the bare head returns the exact `ParseError` variant.

| Test | Rows |
|---|---|
| `bare_cr_in_the_request_line_a_name_or_a_value_is_refused_not_repaired` | `smug.cr-only` |
| `whitespace_preceded_lines_after_the_start_line_are_rejected_not_skipped` | `smug.line-start-ws` |
| `request_lines_with_other_whitespace_or_the_wrong_part_count_are_400` | `smug.reqline-ws`, `msg.reqline` |
| `an_invalid_target_is_never_fixed_up_and_served` | `smug.no-autocorrect` |
| `repeated_missing_or_empty_host_is_400_whatever_the_case_of_the_name` | `smug.host-dup` |
| `every_version_form_that_is_not_one_zero_or_one_one_is_400_or_505` | `smug.version-forms`, `msg.version` |
| `method_forms_are_501_405_or_400_and_never_normalised` | `smug.method-forms`, `msg.method` |
| `the_four_target_forms_are_served_refused_or_405` | `msg.target.forms` |
| `bytes_after_a_complete_request_are_the_next_request_or_nothing` | `smug.leftover` |
| `a_long_target_is_414_and_a_long_method_is_501_never_a_truncation` | `hdr.reqline` |

## The one code change: a long method is 501, not 414

Before this change a request line longer than `Limits::request_line` was always `414`, whichever part was long: an
8193-octet method, or an endless run of `A` with no space, was answered `414 URI Too Long`. RFC 9112 section 3 paragraph 4
says a method longer than any the server implements SHOULD be 501 and a too-long request-target MUST be 414, and the
`hdr.reqline` row says 501 when the method is the long part. The test
`a_long_target_is_414_and_a_long_method_is_501_never_a_truncation` failed against the old code (`left: [414] right: [501]`)
before the fix was applied.

The fix is `request.rs::overlong_request_line`, used by `parse_head` and by `Session::advance` (the unterminated-line
path). It reads only the first `limit + 1` octets of the line, so the answer cannot depend on how the bytes arrived: if
they contain no SP and are all `tchar` the method alone exceeds the limit and the answer is 501; otherwise 414.

Two existing tests pinned the old status for an endless run of `a` and were changed to match, with a comment:
`hostile_limits.rs::a_big_feed_takes_only_the_cap_and_an_oversize_head_is_refused_once` (414 became 501) and
`session.rs::oversize_heads_get_414_and_431_and_unterminated_input_is_bounded` (accepts 501 or 431 where it accepted 414
or 431). The boundedness each one checks is unchanged.

Pinned residuals (tested, deliberately not "fixed"):

1. A method of at most `max_request_line` octets inside a line that is over the limit is 414. The session cannot tell from
   the first `limit + 1` octets whether the target is short, and `414` is the MUST, `501` only a SHOULD.
2. A line over the limit whose first `limit + 1` octets are not all `tchar` is 414 (a run of CR, parentheses, and so on).
3. `Limits::request_line` bounds the method too: there is no separate "longest method" limit. A method longer than 7
   octets (the longest known one) but within the limit is 501 through the ordinary unknown-method path.

## Mutation sweep

Run in a copy of the worktree outside the repository (`D:\temp\claude\hk\mut`, its own `CARGO_TARGET_DIR`), one mutant
at a time, each followed by the full `cargo test --no-fail-fast`, then restored. Baseline passed before the first mutant.
"Killing test" is the first failing test of the run; `hr:` marks a test in `hostile_rows.rs`. Lines are of the files after
the change above.

| Row | Id | File:line | Mutation | Result | Killing test (first) |
|---|---|---|---|---|---|
| `smug.cr-only` | C1 | `request.rs:489` | request-line check `contains(['\r','\n'])` to `contains('\n')` | killed | hr: `bare_cr_in_the_request_line_a_name_or_a_value_is_refused_not_repaired` |
| `smug.cr-only` | C2 | `request.rs:489` | same for the field lines | killed | `parser_never_panics_and_accepted_heads_hold_invariants`, hr: `bare_cr_in_...` |
| `smug.line-start-ws` | L1 | `request.rs:504` | `return Err(ObsFold)` to `continue` (skip the line) | killed | hr: `whitespace_preceded_lines_after_the_start_line_are_rejected_not_skipped` |
| `smug.line-start-ws` | L2 | `request.rs:504` | `starts_with([' ', '\t'])` to `[' ']` | killed | hr: `whitespace_preceded_lines_...`, `invalid_heads` |
| `smug.reqline-ws` | W1 | `request.rs:368` | `split(' ')` to `split_ascii_whitespace()` | killed | hr: `request_lines_with_other_whitespace_or_the_wrong_part_count_are_400` |
| `smug.reqline-ws` | W2 | `request.rs:369` | drop `\|\| parts.iter().any(\|p\| p.is_empty())` | killed | hr: `request_lines_with_other_whitespace_...` |
| `smug.reqline-ws` | W3 | `request.rs:369` | `parts.len() != 3` to `< 3` | killed | hr: `an_invalid_target_is_never_fixed_up_and_served` |
| `smug.no-autocorrect` | A1 | `request.rs:324` | drop `!valid_pct_string(path, b"/")` | killed | hr: `an_invalid_target_is_never_fixed_up_and_served` |
| `smug.no-autocorrect` | A2 | `request.rs:481` | byte filter `0x20..0x7f` to `0x20..=0x7f` (admit DEL) | killed | hr: `an_invalid_target_is_never_fixed_up_and_served` |
| `smug.host-dup` | H1 | `request.rs:523` | `host_values.len() > 1` to `> 2` | killed | hr: `repeated_missing_or_empty_host_is_400_whatever_the_case_of_the_name` |
| `smug.host-dup` | H2 | `request.rs:528` | missing `Host` on 1.1 no longer refused | killed | hr: `repeated_missing_or_empty_host_...` |
| `smug.host-dup` | H3 | `request.rs:265` | drop `h.is_empty() \|\|` (empty host accepted) | killed | hr: `the_four_target_forms_are_served_refused_or_405`, `repeated_missing_or_empty_host_...` |
| `smug.host-dup` | H4 | `request.rs:512` | name `hOsT` kept in its own case (not counted as Host) | killed | hr: `repeated_missing_or_empty_host_is_400_whatever_the_case_of_the_name` |
| `smug.version-forms` | V1 | `request.rs:387` | `b.len() == 8` to `>= 8` | killed | hr: `every_version_form_that_is_not_one_zero_or_one_one_is_400_or_505` |
| `smug.version-forms` | V2 | `request.rs:388` | `starts_with("HTTP/")` made case-insensitive | killed | hr: `every_version_form_...` |
| `smug.version-forms` | V3 | `request.rs:383` | `"HTTP/1.1"` matched case-insensitively | killed | hr: `every_version_form_...` |
| `smug.version-forms` | V4 | `request.rs:390` | drop `b[6] == b'.'` | killed | hr: `every_version_form_...` |
| `smug.version-forms` | V5 | `request.rs:389` | drop `b[5].is_ascii_digit()` | killed | hr: `every_version_form_...` |
| `msg.version` | V6 | `request.rs:384` | `"HTTP/1.0"` parsed as `Http11` | killed | hr: `bytes_after_a_complete_request_...`, `every_version_form_...` |
| `msg.version` | V7 | `request.rs:393` | 505 answer for a well-formed version becomes `BadVersion` | killed | hr: `every_version_form_...` |
| `smug.method-forms` | M1 | `request.rs:377` | `"GET"` matched case-insensitively | killed | hr: `method_forms_are_501_405_or_400_and_never_normalised` |
| `smug.method-forms` | M2 | `request.rs:373` | `is_token` check removed | killed | hr: `method_forms_...`, `field_name_and_method_accept_exactly_the_tchar_set` |
| `smug.method-forms` | M3 | `request.rs:379` | `KNOWN_UNSERVED` matched case-insensitively | killed | hr: `method_forms_...` (only this test) |
| `msg.method` | M4 | `request.rs:380` | unknown token answers `BadMethod` instead of 501 | killed | hr: `method_forms_...` |
| `msg.method` | M5 | `request.rs:289` | `OPTIONS` removed from the known-unserved set | killed | hr: `the_four_target_forms_...`, `method_forms_...` |
| `msg.target.forms` | F1 | `request.rs:301` | `http://` scheme matched case-sensitively | killed | hr: `the_four_target_forms_are_served_refused_or_405` |
| `msg.target.forms` | F2 | `request.rs:307` | empty path after authority no longer becomes `/` | killed | hr: `the_four_target_forms_...` |
| `msg.target.forms` | F3 | `request.rs:531` | `Host` wins over the absolute-form authority | killed | hr: `the_four_target_forms_...`, `absolute_form_wins_over_host` |
| `msg.target.forms` | F4 | `request.rs:289` | `CONNECT` removed from the known-unserved set | killed | hr: `the_four_target_forms_...`, `method_forms_...` |
| `hdr.reqline` | R1 | `request.rs:467` | `first_line > max` to `>=` | killed | hr: `a_long_target_is_414_and_a_long_method_is_501_never_a_truncation`, `head_and_request_line_limits_are_inclusive` |
| `hdr.reqline` | R2 | `request.rs:196` | `all(is_tchar)` to `any(is_tchar)` | killed | hr: `a_long_target_is_414_...`, `an_endless_request_line_is_refused_at_the_line_limit_plus_one` |
| `hdr.reqline` | R3 | `request.rs:195` | probe `limit + 1` octets to `limit` | killed | hr: `a_long_target_is_414_...` (only this test) |
| `hdr.reqline` | R4 | `request.rs:33` | default `max_request_line` 8192 to 7999 | killed | hr: `a_long_target_is_414_...`, `a_huge_uri_under_the_line_limit_is_refused_by_the_sandbox_not_served` |
| `hdr.reqline` | R5 | `request.rs:399` | `target_s.len() > max_request_line` raised by 100000 | **survived, equivalent** | none: see below |
| `hdr.reqline` | R6 | `session.rs:155` | unterminated over-limit line always `RequestLineTooLong` | killed | hr: `a_long_target_is_414_...`, `a_big_feed_takes_only_the_cap_...` |
| `hdr.reqline` | R7 | `session.rs:154` | `line_len > max` to `>=` | killed | hr: `a_long_target_is_414_...`, `an_endless_request_line_is_refused_at_the_line_limit_plus_one` |
| `hdr.reqline` | R8 | `request.rs:197` | 501 and 414 arms swapped | killed | `an_endless_request_line_is_refused_at_the_line_limit_plus_one`, `trickled_cr_and_lf_bytes_...` |
| `smug.leftover` | P1 | `session.rs:119` | `advance` no longer waits while a response is pending | killed | hr: `bytes_after_a_complete_request_are_the_next_request_or_nothing`, `input_pipelined_behind_an_unread_response_is_bounded_by_the_cap` |
| `smug.leftover` | P2 | `session.rs:107` | `feed` after a close no longer discards | killed | hr: `bytes_after_a_complete_request_...`, `a_big_feed_takes_only_the_cap_...` |
| `smug.leftover` | P3 | `session.rs:231` | `close = !req.persistent` to `false` | killed | hr: `bytes_after_a_complete_request_...`, `connection_close_in_a_pipeline_answers_that_request_and_no_later_one` |
| `smug.leftover` | P4 | `session.rs:353` | drop the in-loop `self.advance()` | **survived, equivalent** | the identical call after the loop starts the next request: see below |
| `smug.leftover` | P4c | `session.rs:364` | drop the after-loop `self.advance()` | killed | `response_ending_exactly_at_buffer_end_still_starts_the_next_one` |
| `smug.leftover` | P5 | `session.rs:224` | `close_after` never set on a close response | killed | `a_bad_request_inside_a_pipeline_ends_it_and_the_rest_is_never_answered` |
| `smug.leftover` | P6 | `session.rs:187` | error responses sent without `close` | killed | `a_bad_request_inside_a_pipeline_...`, `session_output_is_independent_of_fragmentation` |
| `smug.leftover` | P7 | `session.rs:165` | consumed head not drained from the buffer | killed by non-termination | the session re-parses the same head forever and the test binaries grew past 10 GB until killed by hand; no assertion failed, so this is a hang, not a clean kill |
| `smug.leftover` | B1 | `request.rs:425` | `Content-Length > 0` refusal raised to `> 1000` | killed | hr: `bytes_after_a_complete_request_are_the_next_request_or_nothing` |

R5 is a dead check: `parse_head` already returns 414 when the first line is over the limit, and the target is a part of
that line, so `target_s.len() > limits.max_request_line` in `parse_request_line` can never be true. P4 is a redundant
call: the loop in `poll_transmit` breaks right after it and the block after the loop calls `advance` again. Neither is
a gap in a test; both are candidates for deletion in a later change (not made here: no bug).

## Verdict per row

"Claimable" means every shape the row text lists is in the corpus with the exact status and close behaviour asserted,
and every mutation of the expression that implements it was killed.

| Row | Verdict | Notes |
|---|---|---|
| `smug.cr-only` | claimable | Request line (as separator, before the method, doubled at the end), field name, field value, a CR hiding `Content-Length` or `Transfer-Encoding`. The chunk-framing, extension and trailer parts stay with the chunked rows. `Strictness::Lenient` does not exist, so "never replaced by SP unless Lenient" holds trivially: nothing replaces. |
| `smug.line-start-ws` | claimable | SP, HTAB, whitespace-only, several, after a valid field, before the empty line, HTTP/1.0, and VT and FF (refused as control bytes, a different variant). |
| `smug.reqline-ws` | claimable | Extra SP (each gap, leading, trailing), tab, VT, FF, bare CR as separator, trailing tab, one to five parts. |
| `smug.no-autocorrect` | claimable | SP, tab and every control in the target, bad and truncated escapes, quote, angle bracket, backslash, fragment, non-ASCII; no `Location` ever. The 301 alternative is not implemented, as the row says. |
| `smug.host-dup` | claimable | Two Hosts (same, different value, three, four case spellings, separated, empty), absent on 1.1, empty or blank on 1.1, empty with an absolute-form target, two with absolute-form, two on 1.0. Pin to know: an empty `Host` is refused even on origin-form, and before absolute-form's "ignore Host" rule (RFC 9112 section 3.2.2 paragraph 8) applies; the row asks for exactly that. |
| `smug.version-forms` | claimable | Every form the row lists plus three dozen more malformed forms, nine well-formed unsupported versions, a missing version, `HTTP/0.9` short requests. |
| `smug.method-forms` | claimable | Lowercase, trailing tab, NUL, 100-octet and 8000-octet and over-limit tokens, empty, non-ASCII, and unknown or known methods with a body that is itself a request (framed and refused, never parsed). |
| `smug.leftover` | claimable | Two requests in one feed, one at a time through a one-byte buffer, a second feed behind an unread response, garbage behind a request, a request after a refusal (discarded, later feeds consumed even at 1 MiB), declared bodies of every size (refused 400, never parsed), `Content-Length: 0`, HTTP/1.0 and `Connection: close`. There is no body reader, so "bytes inside a declared body never reach the parser" is shown by the refusal. RFC 9112 section 6.3 paragraph 8, which the row cites, is addressed to a client; the server-side basis used is section 9.3 paragraph 7. |
| `hdr.reqline` | claimable only if the row sentence is narrowed | Long target 414 (inclusive limit, any cut, HEAD with no body), long method 501 (whole, cut, unterminated, endless), default at least 8000, never a truncation. The row says "501 when the method is [the long part]": today that holds only when the method alone exceeds the limit (residual 1 above). |
| `msg.reqline` | claimable | The same corpus as `smug.reqline-ws`. The "`Strictness`" gap in `evidence.md` does not touch this row's text. |
| `msg.version` | claimable | `HTTP/1.1` and `HTTP/1.0` served and answered with an `HTTP/1.1` status line, 505 for every other well-formed version, 400 for the rest. Note: RFC 9110 section 15.6.6 paragraph 1 speaks of the *major* version; answering 505 to `HTTP/1.2` is this crate's choice, pinned. |
| `msg.method` | **not claimable** | The behaviour is fully tested, but the row says the known set "comes from `src.iana`", which is not done: the set is provisional. |
| `msg.target.forms` | claimable with one note | Origin-form served; absolute-form accepted (three scheme cases, empty path, query only, authority from the target and not `Host`); authority-form and asterisk-form refused 400 (GET and HEAD) or 405 (CONNECT, OPTIONS). `res.options` does not exist, so "or answered by `res.options`" is not exercised. |

## Not verified

- `Strictness` and `Strictness::Lenient` do not exist in the code, so no row text that depends on them could be tested.
- `src.iana`: the known-method set is the hard-coded `KNOWN_UNSERVED` plus `GET` and `HEAD`.
- P7 is recorded as a hang, not a clean assertion failure.
- Windows line endings: the tests build their inputs with explicit `\r\n` escapes; the checked-in sources are CRLF on this
  machine because of `core.autocrlf`, which does not change any byte the tests send.
