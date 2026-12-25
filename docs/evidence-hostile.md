# Evidence for the `hostile.*`, `hdr.buffer` and `hdr.numerals` rows

Written 2026-12-13 against `src/` as of commit `5c35ae9`. Tests and documents only: nothing under `crates/httpkit/src` was
changed. `ROADMAP.md` was not edited; the verdicts below are a recommendation for whoever flips the rows. No new RFC
statement is made here: the rows' own anchors stand.

`session.rs` was being changed by other work while this was written. A change to what the session accepts (request bodies,
new statuses or header names) is expected to need the fixed sets in `hostile_shared_fuzz.rs` and
`hostile_shared_amplify.rs` updated, and the verdicts re-checked.

## Where the tests are

All under `crates/httpkit/tests/`.

| File | What it holds |
|---|---|
| `lint.rs` | `hostile.noio`: lexes `src/` (comments, doc text and string literals cannot match) and follows `use std::{...}` groups; also no dependency and no build script |
| `hostile_shared_limits.rs` | every `Limits` and `ChunkedLimits` field at and one over, the sandbox constants, and `docs/limits.md` matching the code |
| `hostile_shared_numerals.rs` | every numeral at and past its width; 2^62 in tiny inputs |
| `hostile_shared_split.rs` | every split of every fixture; every prefix of every input to every public parser |
| `hostile_shared_amplify.rs` | error size bound; one range read and sent for a 206, nothing for a 416; parser output no larger than input |
| `hostile_shared_buffer.rs` | the head half of `hdr.buffer` |
| `hostile_shared_fuzz.rs` | seeded mutations and splices through the session |
| `hostile_shared_corpus/`, `hostile_shared_lex/` | the shared fixtures and the lexer |

The corpus takes every request-like string literal from the request suites and every byte-string literal from the chunked
suites by reading those sources, so a new literal fixture is covered without an edit. Fixtures that those suites build with
`format!` from a fragment are **copied** into `built_requests()`: a new fragment there has to be added by hand.

## Two split defects found

Both are in `Session::advance` (`session.rs`), and both are reproduced by
`hostile_shared_split.rs::hostile_differential_known_split_defects`, which is `#[ignore]`d so that the gates stay green.

1. A request line of exactly `max_request_line` octets is served when it arrives whole, and is `414` when a `feed` ends
   between its CR and its LF: the unterminated line is measured with the CR in it (`line_len`, the `self.inbuf.len()` arm).
2. A request line over the limit followed later by a bare LF is `400` when it arrives whole (the bare-LF scan runs first)
   and `414` when the line arrives before the LF.

The first one contradicts `hdr.reqline` (`[ok]`) and the "accepted at the limit" half of `hostile.limits` for one
particular segmentation.

The change that was tried, in a copy outside the repository, with the whole suite and the ignored test then passing:
measure the first line once, before the bare-LF scan and whether or not the head is complete, not counting a final CR
unless the line already holds one (a run of CR must still be refused at the limit plus one, as
`hostile_limits.rs::trickled_cr_and_lf_bytes_cannot_hold_the_buffer_open_forever` pins), and drop the line-length branch
from the `let Some(pos) = term else` arm.

```rust
let lf = self.inbuf.iter().position(|&b| b == b'\n');
let first = &self.inbuf[..lf.unwrap_or(self.inbuf.len())];
let line_len = first
    .strip_suffix(b"\r")
    .filter(|l| !l.contains(&b'\r'))
    .unwrap_or(first)
    .len();
let max = self.cfg.limits.max_request_line;
if line_len > max {
    let err = overlong_request_line(&self.inbuf[..line_len], max);
    self.fail(err);
    return;
}
```

## Verdict per row

| Row | Verdict | Notes |
|---|---|---|
| `hostile.alloc` | claimable | Numerals read from a peer are `Content-Length`, chunk size, port and range positions; none sizes an allocation. Shown with 2^62 values: an allocation from one aborts the test run. An allocation counter is not possible (`unsafe` is forbidden). One `Vec` of field-line slices in `parse_head` is collected before `max_headers` is checked; the head length is already capped by `max_head`. |
| `hostile.amplify` | claimable | The stated multiple is 256 (`docs/limits.md`). A request can get one range; several are ignored. |
| `hostile.limits` | claimable, with defect 1 known | Every clause has a test. The session does not honour "at the limit is accepted" for `max_request_line` under one segmentation. |
| `hdr.numerals` | claimable | `Content-Length` and range positions saturate, chunk size and port are errors. The row says "a saturation the row names": its text should name those two when it is flipped. |
| `hostile.noio` | **not claimable** | The lint the row describes exists and passes. But the row also says no randomness API, and `MemoryFiles` uses `std::collections::HashMap`, whose default hasher is seeded from the operating system. Change: `provider.rs`, `HashMap` to `BTreeMap` (the `use`, the field type); then delete `HASH_CONTAINER_EXCEPTION` from `lint.rs`. |
| `hostile.truncate` | **not claimable as written** | No panic anywhere, and head, session, chunked decoder and date give "need more" or an error for every strict prefix. But `evaluate_range`, `sanitize_path` and `parse_authority` take whole values, and a prefix of a valid one can be valid (`bytes=0-1` begins `bytes=0-10`, `/boot` begins `/boot/a`). No source change can satisfy the sentence; it needs narrowing to: "every strict prefix of a valid request or chunked body gives need-more or an error; a value parser given any prefix returns a refusal or a value within bounds". With that sentence it is claimable. |
| `hostile.differential` | **not claimable** | The two defects above. With the change above, remove the `#[ignore]` and it is claimable. |
| `hostile.fuzz` | **not claimable** | The in-run corpus is built. There is no `cargo fuzz` target set, which the row also asks for: a `crates/httpkit/fuzz/` crate (a separate workspace, depending on `libfuzzer-sys`) with targets over `Session`, `parse_head` and `ChunkedDecoder`. The session is the `conn` engine here. |
| `hdr.buffer` | **not claimable** | The head bound is tested. The row also requires a body window "while a body streams", and the session reads no request body. Needs `Session` to read bodies with a bounded window (`body.stream`). |

## Mutation runs

Run in a copy of the worktree outside the repository with its own target directory, one change at a time, restored after
each. "Killed" names the first failing tests; "abort" means the process died on the allocation, which fails the run.

### `hostile.noio`

Each was appended to a source file and the built lint test run over the copy: `use std::net::TcpStream;`, `use std::fs;`,
`use std::time::SystemTime;`, `std::thread::yield_now()`, `std::env::var`, `unsafe { }`,
`use std::{fmt as f2, fs::File};`, `std::process::id()`, `RandomState`, `HashSet` in `session.rs`, and a
`[dependencies]` table in the manifest. All eleven failed the lint. The control, the same words in a comment and in a
string literal, passed.

### Behaviour

| Id | Row | Change to `src/` | Result |
|---|---|---|---|
| L1a, L1b | `hostile.limits` | `max_request_line` comparison `>` to `>=`; to `> limit + 1` (`request.rs`) | killed: `hostile_limits_max_request_line_at_and_one_over` |
| L2a, L2b | `hostile.limits` | the same two for `max_header_line` | killed: `hostile_limits_max_header_line_at_and_one_over` |
| L3a, L3b | `hostile.limits` | the same two for `max_headers` | killed: `hostile_limits_max_headers_at_and_one_over` |
| L4a, L4b | `hostile.limits` | the same two for `max_head` | killed: `hostile_limits_max_head_at_and_one_over` |
| C1a to C6b | `hostile.limits` | the same two for each of the six `ChunkedLimits` comparisons (`chunked.rs`) | all twelve killed, each by its `hostile_limits_chunked_*_at_and_one_over` |
| S1 to S3 | `hostile.limits` | each sandbox cap comparison moved by one (`sandbox.rs`) | killed: `hostile_limits_sandbox_constants_at_and_one_over` |
| K1 | `hostile.limits` | default `max_headers` 64 to 65 | killed: `hostile_limits_every_field_and_default_is_listed_in_docs` |
| K2 | `hostile.limits` | the `max_head` row removed from `docs/limits.md` | killed: the same test |
| A1 | `hostile.alloc` | reserve the chunk size when its line ends | abort: `hostile_shared_numerals.rs` |
| A2 | `hostile.alloc` | `Vec::with_capacity(content_length)` before the refusal | abort |
| A3 | `hostile.alloc` | `Vec::with_capacity` of the range length | abort |
| A4 | `hostile.alloc` | `Vec::with_capacity` of the file length | killed: `hostile_alloc_a_huge_range_or_file_is_streamed_through_the_callers_buffer` |
| U1 | `hdr.numerals` | `Content-Length` read with wrapping arithmetic | killed: `hdr_numerals_content_length_never_wraps` |
| U2 | `hdr.numerals` | chunk size wraps | killed: `hdr_numerals_chunk_size_past_u64_is_an_error` |
| U3 | `hdr.numerals` | port read as `u32` and cast to `u16` | killed: `hdr_numerals_port_is_u16` |
| U4 | `hdr.numerals` | range digits wrap | killed: `hdr_numerals_range_positions_saturate` |
| P1 | `hostile.amplify` | error text repeated twelve times | killed: `..._every_fixed_error_is_within_the_stated_bound`, `..._costs_one_range_...` |
| P2 | `hostile.amplify` | the first of several ranges is served | killed: `..._a_206_or_416_costs_one_range_...` |
| P3 | `hostile.amplify` | a 206 sends to the end of the file | killed: both of the above |
| P4 | `hostile.amplify` | a 416 carries the file | killed: both of the above |
| P5 | `hostile.amplify` | the parsed path repeated | killed: `..._no_value_parser_returns_more_than_it_was_given` and both of the above |
| P6 | `hostile.amplify` | the chunked sink called twice | survived the first run (framing outweighed the data in every fixture); a one-chunk 4096 octet case was added and it is killed by `..._no_value_parser_returns_more_than_it_was_given` |
| B1 | `hdr.buffer`, `hostile.fuzz` | input cap removed | killed: both `hdr_buffer_*_at_most_the_cap*` tests and `hostile_fuzz_mutated_limit_fixtures_through_the_session` |
| B2 | `hdr.buffer` | cap one larger | killed: both `hdr_buffer_*_at_most_the_cap*` tests |
| T1 | `hostile.truncate` | a head ending `CR LF CR` is taken as complete | killed: the prefix tests and the three split tests over session fixtures |
| T2 | `hostile.truncate` | chunked body done at the final CR | survived the first run; `hostile_truncate_a_valid_chunked_body_is_done_only_at_its_last_octet` was added and kills it |
| T3 | `hostile.truncate` | `parse_head` accepts a head ending in one CRLF | killed: `hostile_truncate_parse_head_refuses_every_prefix` |
| T4 | `hostile.truncate` | the date length check weakened (a panic on a prefix) | killed: `hostile_truncate_every_prefix_of_the_value_parsers` |
| T5 | `hostile.truncate` | range end clamped to `len` instead of `len - 1` | killed: the same test |
| T6 | `hostile.truncate` | an escape indexed without a length check (a panic on a prefix) | killed: the same test |
| D1 | `hostile.differential` | the skipped blank line not remembered | killed: `hostile_differential_every_smuggling_fixture_in_every_split` |
| D2 | `hostile.differential` | chunk data treated as ended when a read ends | killed: `hostile_differential_every_chunked_fixture_in_every_split` |
| F1 | `hostile.fuzz` | a `Server` field added to responses | killed: both `hostile_fuzz_*` tests |
| F2 | `hostile.fuzz` | the sandbox refusal replaced by `expect` | killed: `hostile_fuzz_mutated_and_spliced_fixtures_through_the_session` |

## `hostile.panic`, 2026-12-14

Closed. `crates/httpkit/src/lib.rs` denies, outside tests, `arithmetic_side_effects`, `expect_used`,
`indexing_slicing`, `panic`, `string_slice`, `todo`, `unimplemented`, `unreachable` and `unwrap_used`. The gate is
`cargo clippy`; `cargo test` alone does not run it, so `tests/lint.rs` checks that the list is there. The library had
about 300 flagged sites. All were rewritten but two functions, `civil_from_days` and `days_from_civil` in `date.rs`,
which keep an `allow` with the invariant in their comment and a unit test that calls each outside it and overflows (only
with debug assertions, where overflow panics).

What clippy does not see (`assert!` and its family, `drain`, `copy_from_slice`, `split_at`, `split_off`, `remove`,
`insert` and others) `tests/lint.rs` refuses by name, with `src/octets.rs` holding the bounded forms. What neither sees:
an allocation that fails aborts (`hostile.alloc` bounds what a peer can ask for), and a panic inside a program's own
`FileProvider`, content-type function or `Read` is that program's. `httpkit-cli` is not covered: the row is about the
library.

No behaviour change, except for code that breaks a trait's contract: a `FileProvider::read_at` or a `Read::read` that
returns more than the length of the buffer it was given is now an `InvalidData` error. Checked beyond the suites by
running the library before and after the change side by side, outside the repository, over 300,000 seeded inputs
through `parse_head`, the value parsers, the preconditions, `Session`, `conn`, the client and the chunked decoder, and
comparing everything each returned: no difference. Two changes planted in the new copy were each found.

| Id | What was broken | Result |
|---|---|---|
| M1, M2, M3 | an `unwrap`, an index, an addition planted in `range.rs` | `cargo clippy` fails |
| M4 | `unwrap_used` removed from the deny list | `hostile_panic_the_lints_are_denied_and_no_other_exception_exists` fails |
| M5 | an `allow(clippy::indexing_slicing)` added | the same test fails |
| M6, M7 | an `assert!`, a `drain` planted | `hostile_panic_the_sources_use_no_panicking_macro_or_slice_method` fails |
| M8 | the range check of `format_http_date` removed | `date_out_of_range_is_an_error` fails on the overflow |
| M9 | the unit test's out-of-range argument replaced by 0 | the test fails: it is the argument that overflows |
| M10 | the bound in `octets::consume` removed | `past_the_end_is_what_there_is` fails |
| - | the two over-claim tests against `session.rs` and `client.rs` as before | both fail on a panic |

## `hostile.truncate`, 2026-12-14

Closed with the row's sentence narrowed to what a parser of a whole value can do, as the verdict above proposed. The
suites were already there but for `conn`, which now has its own test over every prefix of six request shapes (content by
length and chunked with extensions and trailers, `Expect`, `OPTIONS *`, a leading empty line).

| Id | What was broken | Failing tests (`hostile_shared_split.rs`) |
|---|---|---|
| T1 | a head ending `CR LF CR` taken as complete | the waited-for, `conn` and session prefix tests |
| T2 | chunked body done at the final CR | the chunked body and `conn` tests |
| T3 | `conn` ends content one octet early | the `conn` test |
| T4 | `conn` does not look for the end of the stream in content | the `conn` test |
| T5 | `parse_head` takes a head ending in one CRLF | the `parse_head` and `conn` tests |
| T6 | range end clamped to `len` | the value parser test |

## `hostile.fuzz`, 2026-12-14

Closed; both reasons of the earlier verdict are gone. The corpus runs through `conn`
(`tests/hostile_conn_fuzz.rs`), and there is a `cargo fuzz` target set, `crates/httpkit/fuzz`.

The tests mutate and splice the `smug.*` and `hdr.*` fixtures of the other suites and requests with content, from a
fixed seed. Two run each input through `conn` under default and small limits, whole and cut at random, and compare; the
third calls the engine in random order (answering early or twice, streaming, moving time, either transport).
"Bounded memory" is measured as what `feed` takes while the program does nothing, the size of each content piece and
in total, and the number of header fields; no test counts heap octets. "Output from the fixed set" is checked on every
response of the first two, where the program answers with a status and nothing else; the third checks only that what is
sent begins as a response and stays small. The tests take a few seconds; with `HTTPKIT_FUZZ_ITERATIONS=2000000` in a
release build they passed.

The targets (`conn`, `session`, `parsers`) need nightly. `cargo-fuzz` was not installed, so they were built with
`cargo +nightly build --release` and the sanitizer flags cargo-fuzz passes, on Windows MSVC, and each run for 40
seconds (0.5 to 2 million inputs, no finding). A panic planted in `conn`'s content reading was found by the `conn`
target at once. `libfuzzer-sys` and what it pulls in are in the fuzz directory's own lock file only; `cargo package`
leaves the directory out.

| Id | What was broken | Failing tests |
|---|---|---|
| F1 | `conn` panics on a three-octet piece of content | all three |
| F2 | `feed` takes everything | the two corpus tests |
| F3 | another `Content-Type` on refusals | the two corpus tests |
| F4 | a chunked fault reported before the data in front of it | the two corpus tests |
| F5 | `finish` panics with no exchange | the random-calls test |

## `conn` and `Session` on framing, 2026-12-14

`hostile_differential_conn_and_session_find_the_same_request_boundaries` gives the same octets to both, one at a
time, under default and small limits, with `Session` draining content and refusing it, and requires each answer to come
after the same number of octets, with the same status and the same decision to close. Fixtures and mutants of them,
up to 1024 octets. No disagreement about where a request ends was found, also with 2,000,000 mutants in a release build.

Where the two differ on purpose, the comparison stops or allows for it, and in each case `Session` closes or reads the
same octets:

- a method `Session` does not serve is refused from the request line (`405`, `501`), and the connection closed;
- under the default body policy a request with content is refused at its head and the connection closed, where `conn`
  reads the content;
- under the default body policy `Session` does not look at `Expect`, where `conn` answers `417` to an unknown one.

| Id | What was broken | Result |
|---|---|---|
| D2 | `Session` drains one octet less than declared | the test fails |
| D3 | `Session` ends a chunked body one octet early | the test fails |
| D4 | `conn` reads one octet less than declared | the test fails |

A mutant in which `conn` takes an octet after the content passes this test, which feeds one octet at a time, and fails
the two corpus tests, which compare whole input with cut input (D1).

## One module for the token and field-value checks, 2026-12-14

The checks for `tchar`, token and field-value octets were written three times, in `request.rs`, `client.rs` and
`chunked.rs` (`conn` reaches them through `request` and `chunked`; it has none of its own). They are now in
`src/message.rs`, private to the crate, and the three call it. Nothing public changed.

`tests/message_differential.rs` keeps a copy of the old checks and compares them with the public paths: `parse_head`
(method, field name, field value), `RequestSpec::validate` (method, field name, field value), the client's response
parser (field name, field value, reason phrase, transfer-coding name) and `ChunkedDecoder` (trailer names and the first
and later octets of an extension name). The inputs are every octet value alone, at the front, in the middle and at the
end of a name, runs at 63 to 1000 octets, and 1500 random strings per path from three alphabets. The test passes on the
sources from before the move as well as after it.

| Id | What was broken | Result |
|---|---|---|
| M1 | `message::is_tchar` stops accepting `\|` | seven of the nine tests fail (server, client and chunked) |
| M2 | `message::is_field_text` takes `0x7E` for the limit and not `0x7F` | the client request, reason phrase and transfer-coding tests fail |

## The response header-value check calls the shared helper, 2026-12-16

`response.rs::encode_status_head` (behind `encode_head`, `Connection::respond` and `Session`) carried a header-value check
of its own, `b == b'\t' || (0x20..0x7f).contains(&b)`, which is `message::is_field_text_ascii` written out again. It now
calls that helper. The header-name rule there (letters, digits and `-`, stricter than `token`) is unchanged. Nothing public
changed.

`tests/response_value_differential.rs` keeps a copy of the old check and compares it with `encode_head` as the public path:
each of U+0000 to U+00FF alone, at the front, at the end, in the middle and repeated (a `&str` cannot hold a lone octet from
0x80 up, so those go in as the characters whose encoding is two octets from 0x80 up), the empty value, and values of 63 to
70000 octets with one of ten different characters (NUL, CR, LF, DEL, U+0080, U+00E9, U+1F600, HTAB, SP, `~`) at the front,
middle and end. It passes on the sources from before the change as well as after it.

| Id | What was broken | Result |
|---|---|---|
| V1 | `message::is_field_text_ascii` returns `is_field_text(b)`, dropping the `is_ascii` test | both tests fail (a value with U+00E9 is accepted) |

## `exchange_to`, `Deadline`, `uri` and `redirect` reviewed adversarially, 2026-12-24

Review of commits `db8a82a` and `2f31a65`. One defect was found and fixed.

**A sink failure left a short response to take.** When the response had ended and the sink of `exchange_to` then failed,
the connection was aborted but the response stayed in it, and `poll_response` returned it with `Content-Length: 10000`
and only the content not yet written out, against the rule that a cut response is never a short body (RFC 9112 section 8).
`a_sink_failure_leaves_no_short_response_to_take` (`tests/client_stream.rs`) failed before the fix, in all three
framings.

**Claims now held on every run.** `tests/hostile_shared_redirect/mod.rs` states what must hold of `uri` and `redirect`
for any input: an accepted URI is one `RequestSpec::validate` takes, reads back as itself, has a lower-case host and no
userinfo, and its `Host` value is read by `parse_authority` as the same port; `join` equals `resolve` followed by
`parse`; a redirect that is not followed changes nothing; a followed one stays within the limit, does not go from
`https` to `http` unless asked, keeps no secret across an origin and brings none back, leaves a request the client
sends, and keeps method and content for `307` and `308`. `tests/hostile_redirect.rs` runs them over a seeded mutation
corpus (100000 inputs each; also run once with 5000000 in release, no failure), and `fuzz/fuzz_targets/uri.rs` and
`redirect.rs` run the same file under libFuzzer. The lock file of `fuzz/` still named `httpkit` 0.1.0 and was brought to
0.2.0.

Both new targets were run on Windows for 200 s each, built with nightly and the sanitizer flags passed by hand since
`cargo fuzz` is not installed there: `uri` 519634 runs and `redirect` 91713, no finding.

Mutation runs, each reverted afterwards, each failing a test named above:

| What was broken | Failed |
|---|---|
| secrets kept across origins | `hostile_redirect_corpus` |
| the `https` to `http` refusal removed | `hostile_redirect_corpus` |
| `Host` kept on a hop | `hostile_redirect_corpus` |
| `Upgrade` kept on a hop | `hostile_redirect_corpus` |
| the redirect limit off by one | `hostile_redirect_corpus` |
| the host not lower-cased | both corpus tests |
| userinfo accepted and dropped | `hostile_uri_corpus` |
| dot segments kept by `parse` | `hostile_uri_corpus` |
| the scheme left out of `same_origin` | `hostile_redirect_corpus` |
| the waiting response kept after a sink failure | `a_sink_failure_leaves_no_short_response_to_take` |

**Read and found sound, by inspection.** The request target and `Host` of every `HttpUri` pass the client's own checks,
and a `Location` with CR, LF, SP or a non-ASCII octet is refused, so a redirect adds nothing to a request head. Other
spellings of a host (a trailing dot, another form of an IPv6 address) are other origins, so secrets are removed rather
than kept. The cap of `exchange_to` is accepted at and refused one over in each framing, a chunk size is compared by
subtraction and a `Content-Length` past 64 bits is over any cap. `Deadline` asks before every `read`, `write` and
`flush`, and does not ask again once it has answered.

**Left as they are, for the owner to decide.**

* `POST` becomes `GET` on `301` and `302`.
* `307` and `308` send the content to another origin unless the caller's predicate refuses.
* Caller fields other than `Authorization`, `Cookie`, `Proxy-Authorization` and those named cross origins, `Referer` and
  `Origin` among them (RFC 9110 section 15.4 says to consider removing where there are security implications).
* `OPTIONS` redirected to a URI with an empty path and no query is sent as `OPTIONS /`, since `HttpUri` makes the path
  `/`; RFC 9112 section 3.2.4 has `*` for a server as a whole, and RFC 9110 section 4.2.3 excepts `OPTIONS` from the
  equivalence.
* `Redirect` derives `Debug`, which prints the field values, credentials included.
* A sink that panics and is caught leaves the connection in the middle of a response, part of its content gone.

## A longer fuzzing campaign, 2026-12-25

Run on the sources of `e7e8cce`. No crash, no failed assertion, no timeout (20 s limit) and no AddressSanitizer report
from any target. Nothing under `crates/httpkit/src` was changed.

### What the targets now assert

Before this, `conn`, `session` and `parsers` looked for panics (and, in `conn`, a wedge). The client's response reader
had no target.

| Target | Asserted, besides no panic |
|---|---|
| `conn` | the same requests, content, failures, output and closing however the input is cut, for a program that answers at the head, at the end or streams; the client reads each response back with its status, an echoed field and its content, with nothing left over |
| `session` | the same output and closing however the input is cut, under default and small limits, draining content or refusing it |
| `differential` (new) | `conn` and `Session` answer each request after the same number of octets, with the same status and decision to close; the comparison is a copy of the one in `tests/hostile_conn_fuzz.rs` |
| `chunked` (new, out of `parsers`) | the same data, end, error and trailers however the body is cut, under default and small limits; what `encode_chunk` writes decodes to what it was given |
| `client` (new) | the same response or error however the input is cut; limits hold; `exchange` agrees with `feed`, and `exchange_to` sends its sink what `exchange` keeps |
| `parsers` | an accepted head is within its limits and not accepted one octet short; an accepted path stays in the sandbox; a date and an entity tag read back as themselves; a range lies inside the representation; `evaluate_preconditions` is called too |
| `uri`, `redirect` | unchanged: the claims of `tests/hostile_shared_redirect` |

### Numbers

`cargo +nightly build --release --offline --target x86_64-pc-windows-msvc` with rustc 1.102.0-nightly (2026-12-12),
`libfuzzer-sys` 0.4.13, the sancov and AddressSanitizer flags cargo-fuzz passes, debug assertions and overflow checks.
Four targets at a time, each on one process, on a PC whose processors other work held at 100 %, so the counts are low
for the time. Seeds were the string literals of `tests/`, with the option octets in front, at most 500 files a target (two starts given up for slowness added some).
`-max_len` was 4096 (`differential` 1025), with a dictionary of HTTP tokens and `-print_funcs=0` (on Windows, naming
each new function stalls the run).

| Target | Seconds | Inputs | Coverage (`cov`) | Features (`ft`) | Corpus at the end |
|---|---|---|---|---|---|
| `conn` | 1204 | 314,859 | 2375 | 6436 | 1118 |
| `session` | 1247 | 362,678 | 2301 | 5712 | 1194 |
| `differential` | 1244 | 148,178 | 2782 | 8397 | 1161 |
| `client` | 1202 | 334,381 | 1110 | 3009 | 807 |
| `chunked` | 1201 | 974,750 | 420 | 1685 | 716 |
| `parsers` | 1201 | 2,013,284 | 1969 | 7409 | 2332 |
| `uri` | 1201 | 1,766,464 | 815 | 3232 | 857 |
| `redirect` | 1201 | 237,780 | 1021 | 5185 | 1028 |

Every target was still adding to its corpus near the end of its time, so none of them is saturated.

### That the new assertions can fail

One fault at a time was switched on in a copy of the tree outside the repository, and the target run from the corpus
the campaign left. Each was found within 90 s.

| Fault | Target that failed |
|---|---|
| `conn` reports a chunked fault in front of the data before it | `conn` |
| the chunked decoder loses a data octet that arrives alone | `chunked`, `conn` |
| `Session` refuses a head when a read ends inside its terminator | `session`, `differential` |
| the client misses the end of counted content when its last octet arrives alone | `client` |
| `exchange_to` leaves a single octet out of the sink | `client` |
| a range end clamped to `len` | `parsers` |

### Not covered

The `conn` engine called in an arbitrary order, its timeouts and `on_time`, `Session` over a failing or
unknown-length `FileProvider`, `Session` time limits, `OPTIONS` configuration and content types, the client's request
writer with arbitrary fields and bodies, `Deadline`, a failing sink or stream, the preconditions' outcomes (only that
they are reached without a panic), and `httpkit-cli`. Inputs longer than 4096 octets were not tried, so the default
limits above that size (request line, head, `max_body`, the input and output windows) were not reached from `conn`,
`session` or `client`; the small limits were. Linux and other sanitizers were not used.
