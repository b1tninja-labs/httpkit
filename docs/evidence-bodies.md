# Evidence for request content in `Session` (`BodyPolicy::Drain`)

Written 2026-12-13. RFC text read through the primarysource tools for this work: RFC 9112 sections 6.1, 6.2, 6.3, 7,
7.1, 8, 9.3 and 9.6; RFC 9110 sections 5.3, 5.6.1, 10.1.1, 10.1.4, 15.2, 15.5.14 and 15.5.18; `rfc_errata` of
RFC 9112 (its two verified errata, 7744 and 8284, change nothing used here).

## What was added

`Session::set_body_policy(BodyPolicy)`, default `BodyPolicy::Refuse`. A setter and not a `Config` field: `Config`
is a public struct with public fields, so a new field would break an exhaustive literal. `Status` and `ParseError`
are exhaustive public enums, so 413 and 417 are crate-private values, not new variants.

## Choices the RFC leaves open

- The answer is written after the content has been read, so faulty or oversized chunked content still gets 400 or
  413 instead of following a 200.
- `100 Continue` is sent whenever content is to be read, even if some of it has already arrived (RFC 9110 section
  10.1.1 paragraph 13 allows omitting it); omitting it would make the output depend on how the input was split.
  The exception is a target the path sandbox refuses, which gets its 400 at once.
- A method the server does not serve is refused from the request line (405 or 501, close) under both policies.
- `chunked` alone is accepted. A list ending in `chunked` with another coding is 501 (RFC 9112 section 6.1
  paragraph 11); a list not ending in the bare name `chunked`, or naming it twice, is 400 (section 6.3 item 4,
  section 6.1 paragraph 4). So `gzip` alone is 400, not 501.
- Every chunked limit answers 413; `max_body` also bounds `Content-Length`.
- `Expect` is ignored on HTTP/1.0 altogether, and under `Refuse`.

## Tests

`crates/httpkit/tests/bodies.rs`. Fixtures with a request hidden in or behind the content, each run whole, at every
single and double split, and a byte at a time with several output buffer sizes; a seeded mutation loop
(`HTTPKIT_FUZZ_ITERATIONS`) comparing a split run with a whole one; incomplete content at every cut; limits at and
one over; back-pressure with a 128-octet head limit; the default policy compared byte for byte with literal
responses.

## Mutation sweep

One expression per mutant in a copy of the worktree outside the repository: `cargo test -p httpkit --test bodies`,
then the whole `cargo test` for any mutant that passed it, then the file restored. Built with `opt-level = 2`
(overflow checks stay on). A no-op baseline mutant passed the whole suite.

**78 mutants: 74 killed, 4 survived (explained below), 0 not applied, 0 compile errors.**

| Id | File | What it guards | Mutation | Killing test (`bodies.rs`) |
|---|---|---|---|---|
| B01 | `body.rs` | empty list members ignored | `.filter(\|m\| !m.is_empty())` -> `.filter(\|_\| true)` | `smug_te_obfuscation_and_dup` (+1 more) |
| B02 | `body.rs` | HTAB is OWS | `.map(\|m\| m.trim_matches([' ', '\t']))` -> `.map(\|m\| m.trim_matches([' ']))` | `conn_expect_values` |
| B03 | `body.rs` | members split on comma | `.flat_map(\|(_, v)\| v.split(','))` -> `.flat_map(\|(_, v)\| v.split(';'))` | `fixtures_are_answered_as_stated` (+3 more) |
| B04 | `body.rs` | only the named field | `.filter(move \|(n, _)\| n == name)` -> `.filter(move \|(n, _)\| n == name \|\| n == "host")` | `body_incomplete_waits_and_answers_only_a_whole_body` (+12 more) |
| B05 | `body.rs` | one TE line counts | `req.header_count("transfer-encoding") > 0` -> `req.header_count("transfer-encoding") > 1` | `body_incomplete_waits_and_answers_only_a_whole_body` (+7 more) |
| B06 | `body.rs` | TE with CL refused | `!lengths.is_empty() \|\| req.version` -> `req.version` | `fixtures_are_answered_as_stated` (+1 more) |
| B07 | `body.rs` | TE on 1.0 refused | `\|\| req.version == Version::Http10 { return Err(400);` -> `{ return Err(400);` | `fixtures_are_answered_as_stated` (+1 more) |
| B08 | `body.rs` | status for TE+CL | `\|\| req.version == Version::Http10 { return Err(400);` -> `\|\| req.version == Version::Http10 { return Err(501);` | `fixtures_are_answered_as_stated` (+1 more) |
| B09 | `body.rs` | empty TE is not no TE | `split_last() else { return Err(400);` -> `split_last() else { return Ok(Framing::Empty);` | `smug_te_obfuscation_and_dup` |
| B10 | `body.rs` | final coding case-insensitive | `!last.eq_ignore_ascii_case("chunked")` -> `*last != "chunked"` | `smug_te_obfuscation_and_dup` |
| B11 | `body.rs` | chunked must be final | `!last.eq_ignore_ascii_case("chunked")` -> `false` | `smug_te_obfuscation_and_dup` (+1 more) |
| B12 | `body.rs` | status for chunked not final | `if !last.eq_ignore_ascii_case("chunked") { return Err(400);` -> `if !last.eq_ignore_ascii_case("chunked") { return Err(501);` | `fixtures_are_answered_as_stated` (+3 more) |
| B13 | `body.rs` | chunked twice | `if before.iter().any(` -> `if false && before.iter().any(` | `smug_te_obfuscation_and_dup` |
| B14 | `body.rs` | parameters do not hide a second chunked | `c.split(';').next()` -> `c.split(',').next()` | `smug_te_obfuscation_and_dup` |
| B15 | `body.rs` | BWS before a parameter | `name.trim_end_matches([' ', '\t'])` -> `name.trim_end_matches(['\t'])` | `smug_te_obfuscation_and_dup` |
| B16 | `body.rs` | second chunked case-insensitive | `.eq_ignore_ascii_case("chunked") }) {` -> `.eq("chunked") }) {` | `smug_te_obfuscation_and_dup` |
| B17 | `body.rs` | other codings not implemented | `if !before.is_empty() {` -> `if false {` | `fixtures_are_answered_as_stated` (+2 more) |
| B18 | `body.rs` | status for an unknown coding | `return Err(501);` -> `return Err(400);` | `smug_te_obfuscation_and_dup` (+2 more) |
| B19 | `body.rs` | no CL means empty | `if lengths.is_empty() {` -> `if false {` | survived, see below |
| B20 | `body.rs` | zero length is no content | `Ok(Some(0)) => Ok(Framing::Empty),` -> `Ok(Some(0)) => Ok(Framing::Length(0)),` | `conn_expect_values` |
| B21 | `body.rs` | overflowing length refused | `Ok(None) \| Err(_) => Err(400),` -> `Ok(None) => Ok(Framing::Length(u64::MAX)), Err(_) => Err(400),` | `smug_cl_forms_under_drain` |
| B22 | `body.rs` | malformed length refused | `Ok(None) \| Err(_) => Err(400),` -> `Ok(None) => Err(400), Err(_) => Ok(Framing::Empty),` | `smug_cl_forms_under_drain` |
| B23 | `body.rs` | 1.0 expectation ignored | `if req.version == Version::Http10 { return Expectation::Nothing;` -> `if false { return Expectation::Nothing;` | `conn_expect_values` |
| B24 | `body.rs` | value case-insensitive | `!member.eq_ignore_ascii_case("100-continue")` -> `member != "100-continue"` | `conn_expect_values` |
| B25 | `body.rs` | other expectations are unknown | `return Expectation::Unknown;` -> `continue;` | `conn_expect_values` (+3 more) |
| B26 | `body.rs` | 100-continue recorded | `found = Expectation::Continue;` -> `found = Expectation::Nothing;` | `fixtures_are_answered_as_stated` (+5 more) |
| R01 | `request.rs` | overflow is not saturated | `Ok(canon.parse::<u64>().ok())` -> `Ok(Some(canon.parse::<u64>().unwrap_or(u64::MAX)))` | `smug_cl_forms_under_drain` |
| R02 | `request.rs` | all-zero digits are zero | `return Ok(Some(0));` -> `return Ok(None);` | `conn_expect_values` (+1 more) |
| R03 | `request.rs` | Refuse: overflow refused | `if cl != Some(0) {` -> `if cl > Some(0) {` | `default_policy_is_byte_for_byte_what_0_1_0_sent` |
| R04 | `request.rs` | Refuse: no CL accepted | `let cl = if cl_values.is_empty() { Some(0)` -> `let cl = if cl_values.is_empty() { None` | `default_policy_is_byte_for_byte_what_0_1_0_sent` |
| R05 | `request.rs` | public parser still refuses content | `check_framing(&req.headers, req.version)?;` -> `let _ = check_framing(&req.headers, req.version);` | `a_policy_change_applies_to_the_next_head_only` (+1 more) |
| P01 | `response.rs` | 413 code | `code: 413,` -> `code: 414,` | `refusals_of_head_have_no_content` (+4 more) |
| P02 | `response.rs` | 413 reason | `reason: "Content Too Large",` -> `reason: "Payload Too Large",` | `body_cl_max_body_is_inclusive` |
| P03 | `response.rs` | 417 code | `code: 417,` -> `code: 416,` | `conn_expect_values` (+3 more) |
| P04 | `response.rs` | 417 reason | `reason: "Expectation Failed",` -> `reason: "Expectation failed",` | `conn_expect_values` |
| S01 | `session.rs` | default is Refuse | `body_policy: BodyPolicy::Refuse,` -> `body_policy: BodyPolicy::Drain(ChunkedLimits::default()),` | `default_policy_is_byte_for_byte_what_0_1_0_sent` |
| S02 | `session.rs` | setter stores | `self.body_policy = policy;` -> `let _ = policy;` | `body_stream_takes_a_large_body_in_bounded_pieces` (+12 more) |
| S03 | `session.rs` | content bypasses the head parser | `if self.incoming.is_some() {` -> `if false {` | `body_stream_takes_a_large_body_in_bounded_pieces` (+8 more) |
| S04 | `session.rs` | no head parsing after content in the same pass | `self.drain_content(); return; } if self.inbuf` -> `self.drain_content(); } if self.inbuf` | `body_stream_takes_a_large_body_in_bounded_pieces` (+4 more) |
| S05 | `session.rs` | Drain accepts framed heads | `BodyPolicy::Drain(_) => parse_unframed,` -> `BodyPolicy::Drain(_) => parse_head,` | `body_cl_max_body_is_inclusive` (+12 more) |
| S06 | `session.rs` | Refuse rejects framed heads | `BodyPolicy::Refuse => parse_head,` -> `BodyPolicy::Refuse => parse_unframed,` | `a_policy_change_applies_to_the_next_head_only` (+1 more) |
| S07 | `session.rs` | framing status used | `self.refuse(Status::from_error_code(code), &[], head_only);` -> `self.refuse(Status::BadRequest, &[], head_only);` | `smug_te_obfuscation_and_dup` (+2 more) |
| S08 | `session.rs` | HEAD framing refusal bodiless | `self.refuse(Status::from_error_code(code), &[], head_only);` -> `self.refuse(Status::from_error_code(code), &[], false);` | `refusals_of_head_have_no_content` |
| S09 | `session.rs` | 417 sent | `if expect == Expectation::Unknown {` -> `if false {` | `conn_expect_values` (+3 more) |
| S10 | `session.rs` | 417 with content closes | `if framing == Framing::Empty {` -> `if true {` | `fixtures_are_answered_as_stated` (+2 more) |
| S11 | `session.rs` | 417 without content keeps | `if framing == Framing::Empty {` -> `if false {` | `fixtures_are_answered_as_stated` (+1 more) |
| S12 | `session.rs` | 417 honours close | `!req.persistent, head_only` -> `false, head_only` | `conn_expect_values` |
| S13 | `session.rs` | 417 keeps a persistent connection | `!req.persistent, head_only` -> `true, head_only` | `fixtures_are_answered_as_stated` (+1 more) |
| S14 | `session.rs` | HEAD 417 with content bodiless | `self.refuse(status, &[], head_only); } return;` -> `self.refuse(status, &[], false); } return;` | `refusals_of_head_have_no_content` |
| S15 | `session.rs` | HEAD 417 bodiless | `!req.persistent, head_only` -> `!req.persistent, false` | `refusals_of_head_have_no_content` |
| S16 | `session.rs` | 417 is final | `self.refuse(status, &[], head_only); } return;` -> `self.refuse(status, &[], head_only); }` | `refusals_of_head_have_no_content` (+3 more) |
| S17 | `session.rs` | max_body inclusive | `n > limits.max_body =>` -> `n >= limits.max_body =>` | `body_cl_max_body_is_inclusive` (+1 more) |
| S18 | `session.rs` | one over refused | `n > limits.max_body =>` -> `n > limits.max_body.saturating_add(1) =>` | `body_cl_max_body_is_inclusive` (+4 more) |
| S19 | `session.rs` | HEAD 413 bodiless | `self.refuse(StatusLine::CONTENT_TOO_LARGE, &[], head_only);` -> `self.refuse(StatusLine::CONTENT_TOO_LARGE, &[], false);` | `refusals_of_head_have_no_content` |
| S20 | `session.rs` | caller limits reach the decoder | `ChunkedDecoder::new(limits)` -> `ChunkedDecoder::new(ChunkedLimits::default())` | `refusals_of_head_have_no_content` (+3 more) |
| S21 | `session.rs` | exact length consumed | `Framing::Length(n) => Content::Length(n),` -> `Framing::Length(n) => Content::Length(n - 1),` | `conn_order_back_pressure_holds_around_a_body` (+8 more) |
| S22 | `session.rs` | 100 sent | `if expect == Expectation::Continue {` -> `if false {` | `body_incomplete_waits_and_answers_only_a_whole_body` (+5 more) |
| S23 | `session.rs` | 100 only when asked | `if expect == Expectation::Continue {` -> `if true {` | `conn_expect_values` (+11 more) |
| S24 | `session.rs` | bad target refused before 100 | `if sanitize_path(&req.path).is_err() {` -> `if false {` | `fixtures_are_answered_as_stated` (+1 more) |
| S25 | `session.rs` | head_pos reset for 100 | `self.head_pos = 0; } self.incoming` -> `} self.incoming` | survived, see below |
| S26 | `session.rs` | content in the same feed is consumed | `if !self.sending() { self.drain_content();` -> `if false { self.drain_content();` | `hdr_chunk_limits_are_inclusive_and_answer_413` (+8 more) |
| S27 | `session.rs` | 100 is not overwritten | `if !self.sending() { self.drain_content();` -> `if true { self.drain_content();` | `fixtures_are_answered_as_stated` (+3 more) |
| S28 | `session.rs` | take no more than arrived | `.min(self.inbuf.len());` -> `.min(usize::MAX);` | `body_incomplete_waits_and_answers_only_a_whole_body` (+6 more) |
| S29 | `session.rs` | length wider than usize | `unwrap_or(usize::MAX) .min(self.inbuf.len())` -> `unwrap_or(0) .min(self.inbuf.len())` | survived, see below |
| S30 | `session.rs` | remaining length counted | `*left -= n as u64;` -> `*left -= (n as u64).min(1);` | `conn_expect_values` (+10 more) |
| S31 | `session.rs` | incomplete length not answered | `Ok((n, *left == 0))` -> `Ok((n, true))` | `a_policy_change_applies_to_the_next_head_only` (+6 more) |
| S32 | `session.rs` | incomplete chunked not answered | `(n, progress == Progress::Done)` -> `(n, true)` | `body_incomplete_waits_and_answers_only_a_whole_body` (+3 more) |
| S33 | `session.rs` | pipelined bytes kept | `self.inbuf.drain(..n);` -> `self.inbuf.clear();` | `fixtures_are_answered_as_stated` (+9 more) |
| S34 | `session.rs` | content removed from the buffer | `self.inbuf.drain(..n);` -> `let _ = n;` | `conn_order_back_pressure_holds_around_a_body` (+11 more) |
| S35 | `session.rs` | answered after content | `self.respond(&incoming.req);` -> `let _ = &incoming.req;` | `body_incomplete_waits_and_answers_only_a_whole_body` (+12 more) |
| S36 | `session.rs` | state kept while incomplete | `} else { self.incoming = Some(incoming);` -> `} else { drop(incoming);` | `body_incomplete_waits_and_answers_only_a_whole_body` (+5 more) |
| S37 | `session.rs` | limit errors are 413 | `if e.is_limit() {` -> `if false {` | `fixtures_are_answered_as_stated` (+3 more) |
| S38 | `session.rs` | syntax errors are 400 | `if e.is_limit() {` -> `if true {` | `fixtures_are_answered_as_stated` (+2 more) |
| S39 | `session.rs` | HEAD chunk refusal bodiless | `incoming.req.method == Method::Head);` -> `false);` | `refusals_of_head_have_no_content` |
| S40 | `session.rs` | refusal empties the buffer | `self.simple(status, extra, true, head_only); self.inbuf.clear();` -> `self.simple(status, extra, true, head_only);` | survived, see below |
| S41 | `session.rs` | refusal closes | `self.simple(status, extra, true, head_only);` -> `self.simple(status, extra, false, head_only);` | `a_policy_change_applies_to_the_next_head_only` (+10 more) |
| S42 | `session.rs` | Date threshold (changed line) | `.filter(\|_\| status.code >= 200);` -> `.filter(\|_\| status.code > 200);` | `resp_interim_is_sent_before_any_content_and_carries_no_date` |
| S43 | `session.rs` | interim has no fields | `HTTP/1.1 100 Continue\r\n\r\n` -> `HTTP/1.1 100 Continue\r\nConnection: close\r\n\r\n` | `conn_order_back_pressure_holds_around_a_body` (+2 more) |

### Survivors

- **B19**: Equivalent: with no `Content-Length` line, `parse_content_length(&[])` returns `Ok(Some(0))`, which the match also reads as no content. The early return only states RFC 9112 section 6.3 item 7.
- **S25**: Equivalent: `accept` runs only when nothing is being sent, and every path that empties the output (`poll_transmit`, `abort`) resets `head_pos` to 0. Kept beside the assignment of `head`, as `queue` does.
- **S29**: Not reachable on a 64-bit host: the fallback is used only when the remaining length exceeds `usize::MAX`. No 32-bit target was run.
- **S40**: Equivalent: the refusal also sets `close_after`, so buffered bytes are never read again (`feed` and `advance` both stop). The clear releases memory and was in `fail_for` before this change.

## ROADMAP rows

`ROADMAP.md` is not edited by this change.

| Row | State | Tests in `bodies.rs` | Mutants |
|---|---|---|---|
| `body.none` | closed | `fixtures_are_answered_as_stated`, `conn_expect_values`, `default_policy_is_byte_for_byte_what_0_1_0_sent` | R04, B20 |
| `body.cl` | closed under `Drain`; `Refuse` rejects a positive length | `body_cl_max_body_is_inclusive`, `smug_cl_forms_under_drain` | B20-B22, R01, R02, S17, S18, S21, S30, S31 |
| `body.te.chunked` | closed | `fixtures_are_answered_as_stated`, `body_stream_takes_a_large_body_in_bounded_pieces` | B10, S05, S20, S32 |
| `body.chunked.decode` | closed, with the decoder tests of `evidence-chunked.md` | `smug_te_obfuscation_and_dup` (parameters on `chunked`) | B14-B16 |
| `body.drain-or-close` | closed | `fixtures_are_answered_as_stated`, `conn_order_back_pressure_holds_around_a_body` | S03, S04, S10, S11, S33-S36, S41 |
| `smug.head-get-body` | closed | `fixtures_are_answered_as_stated`, `refusals_of_head_have_no_content` | S03, S05, S34 |
| `resp.interim` | closed | `resp_interim_is_sent_before_any_content_and_carries_no_date`, `conn_expect_values` | S22-S24, S26, S27, S43 |
| `resp.close-signal` | closed for every response whose head is not yet written when the close is decided | every closing case (`expect_with`), `session.rs::keep_alive_and_close_semantics` | S12, S41 |
| `body.te.reject`, `body.te-not-final`, `smug.te-dup`, `smug.te-obfuscation` | partial: exact under `Drain`; `Refuse` still answers 501 where the row wants 400 (for example `chunked, gzip`) | `smug_te_obfuscation_and_dup` | B01-B18 |
| `conn.expect` | partial: exact under `Drain`; `Refuse` and unserved methods do not send 417 | `conn_expect_values` | B23-B26, S09-S16 |
| `body.stream` | partial: not buffered and 413 over the limit, but no `Body`/`End` events reach the caller | `body_stream_takes_a_large_body_in_bounded_pieces` | S17, S37 |
| `body.refused` | open as written: it wants drain then a fixed 4xx as the default; the default here stays 400 and close, and `Drain` answers the request normally | | |
| `body.incomplete` | partial: a part body is never answered, but there is no end-of-input or deadline signal, so the caller must drop the connection | `body_incomplete_waits_and_answers_only_a_whole_body` | S31, S32, S36 |
| `hostile.differential` | partial: the content fixtures only | `hostile_differential_every_split_of_every_body_fixture_is_identical` | |
