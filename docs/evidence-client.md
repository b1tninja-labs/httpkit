# Evidence: the client (`client.rs`)

`crates/httpkit/src/client.rs` is the HTTP/1.1 client connection. Tests are `crates/httpkit/tests/client.rs` (round trips,
including against this crate's `Session`, and every split of every fixture) and
`crates/httpkit/tests/hostile_client.rs` (every prefix, injection, faulty framing, limits at and one over, unsolicited
data, seeded damage and endless input), with shared fixtures in `tests/client_common`, and
`crates/httpkit/tests/client_loopback.rs` (real TCP on 127.0.0.1, described below). All use only the public API.

## Sources

Read through the primarysource MCP server on 2026-12-13: RFC 9112 sections 2.2, 2.3, 3, 4, 5, 6.1, 6.3, 7, 7.1, 7.4, 8,
9.2, 9.3, 9.5, 9.6, 9.8 and 11; RFC 9110 sections 2.5, 5.5, 5.6.2, 7.2, 7.6.1, 8.6, 10.1.1, 15 and 15.2; RFC 8484
sections 4 and 5. The errata of RFC 9112 (two verified, three rejected) change nothing the client implements.

## Choices a reader might not expect

* **Obsolete line folding is replaced by SP** before a value is read (RFC 9112 5.2 paragraph 6, a MUST for a user
  agent). The server still refuses it in a request (5.2 paragraph 4 allows that). Each fold becomes exactly one SP and
  the value is then trimmed. The framing rules run on the result, so `Content-Length: 1` folded onto `2` is the invalid
  value `1 2`, and `chunked` folded onto anything is not `chunked`.
* **A response with a fold in any head is the connection's last.** The RFC does not ask for this; another reader of the
  same octets that did not unfold could frame the response differently, and closing keeps that from reaching a second
  exchange. `is_reusable` is how the caller sees it.
* A line beginning with SP or HTAB directly after the status line is refused, the first of the two options of 2.2
  paragraph 8.
* A transfer coding name that is not a token is now `BadTransferEncoding` (before: read to the close). Without this a
  fold after `chunked` would have changed chunked framing into close-delimited framing with no error.
* A folded field line counts once towards `max_fields`; `max_head` bounds its continuation lines.
* A folded chunked **trailer** is still refused: the decoder is the server's too, and the client drops trailers unread.
  5.2 paragraph 6 asks for replacement "prior to interpreting the field value"; refusing the message is stricter than
  that asks, and is not changed here.
* A response is matched to a request only once the whole request head has been taken by `poll_transmit` (9.2). A server
  that refuses a head before it has all of it (an over-long request line, say) is reported as `UnsolicitedData`.
* Stray CRLF after a response is refused too; 9.2 paragraph 3 allows discarding it but does not require that.
* Every transfer coding but `chunked` is refused, with no option to accept one. The client sends no `TE` and refuses a
  caller's, and 7.4 paragraph 6 says that then "the only acceptable transfer coding is chunked". 6.3 item 4 says how
  long such a body is; it does not oblige a recipient to accept it, and section 6 paragraph 1 says the body is then not
  the content. A quoted comma splits a member, and a piece is then not `chunked`, so it is refused either way.
* A status line that ends straight after the code is accepted. Section 4 paragraph 9 obliges the server to send the SP;
  it says nothing that obliges a recipient to refuse its absence, and paragraph 3 allows lenient parsing while warning
  of response splitting where recipients differ. Here the code is three digits ending at the CRLF, no other reading of
  the octets gives a different status or framing, and nothing else was relaxed (no HTAB, no repeated SP). RFC 9112 has
  no erratum on section 4 (two verified errata, both editorial and elsewhere).
* obs-text in a response field value is kept, one character per octet (RFC 9110 5.5 paragraph 4).

## Mutation sweep

`cargo-mutants` 27.1.0 on a copy of the workspace outside the repository, `--file crates/httpkit/src/client.rs`, running
the two client suites, 60 s time-out. 154 mutants: **138 caught, 7 timed out, 9 did not compile, 0 survived.** After the
sweep `drive` (the loop inside `exchange`) was changed to stop after the end of the stream; its mutants were run again:
none survived.

| Function | Caught | Timed out | Unviable |
|---|---|---|---|
| `check_request` | 22 | | |
| `parse_response_head` | 19 | | 1 |
| `body_phase` | 16 | | 1 |
| `on_head` | 15 | | |
| `step` | 13 | 2 | |
| `is_text`, `is_token` | 12 | | |
| `send_request` | 5 | 1 | |
| `head_octet` | 5 | | |
| `finish`, `drive`, `members` | 12 | 1 | 1 |
| `poll_transmit`, `complete`, `feed`, `is_reusable`, `header` | 15 | 2 | |
| `abandon`, `fail`, `poll_response` | 1 | 1 | 2 |
| `Display`, `Error::source`, `From`, `exchange` | 3 | | 4 |

**The time-outs** are all infinite loops, which the suites cannot pass: `send_request` or `finish` doing nothing (the
pre-change `exchange` loop then never ended; with the changed loop both fail in the suites at once), `poll_transmit` always returning 1 (a drain loop never sees 0),
`poll_response` returning `None`, `complete` doing nothing, and `step` consuming nothing or testing the wrong phase.

**The unviable mutants** return `Default::default()` for a type that has no `Default`.

`exchange` returns `NoResponse` if the end of the stream leaves no response and no error. The connection cannot be in
that state today, so no test reaches the line; it is there so that a fault elsewhere cannot make the loop spin.

### Hand-written mutants

`cargo-mutants` does not delete single conditions or statements, so these were applied one at a time. All 30 were caught.

| Removed or changed | Failing test (first) |
|---|---|
| Refusal of data before the request head has left | `hostile_client_data_before_the_request_head_has_left_is_not_its_response` |
| Refusal of: a quoted `Transfer-Encoding`, TE on HTTP/1.0, TE with `Content-Length`, parameters on `chunked`, `chunked` twice; the TE branch skipped when a length is present | `hostile_client_faulty_framing` |
| Empty `Transfer-Encoding` members skipped | `a_final_coding_other_than_chunked_is_read_to_the_close_and_left_applied` |
| Refusal of `CONNECT`, of `#` in a target, of `*` without `OPTIONS` | `hostile_client_injection_in_the_method_target_and_host` |
| Refusal of non-ASCII in a request value | `hostile_client_injection_in_the_fields` |
| Refusal of another major version | `hostile_client_faulty_status_lines` |
| Interim count reset for each request | `a_connection_carries_one_request_after_another` |
| Unsent content dropped; no reuse after unsent content | `hostile_client_data_before_the_request_head_has_left_is_not_its_response` |
| `max_body` replacing the chunked limit's own | `hostile_client_faulty_chunks` |
| A finished response kept across a later error | `exchange_keeps_a_complete_response_that_junk_follows` |
| The error remembered | `hostile_client_faulty_status_lines` |
| `204`, `304` and `HEAD` having no content | `every_fixture_is_read`, `a_connection_carries_one_request_after_another` |
| `exchange`: response before error, close on an I/O failure, flush, `Interrupted` retried | the `exchange_*` tests |
| `Connection: close` in a request ending reuse | `a_request_that_says_close_ends_the_connection` |
| `Content-Length: 0` completing at once | `any_reason_phrase_and_minor_version_are_accepted` |
| `Content-Length: 0` on an empty `POST` | `the_request_has_host_first_and_a_length_only_where_one_belongs` |
| Only SP and HTAB trimmed from values | `fields_are_lowercased_trimmed_and_looked_up_without_case` |

## Over loopback

`client_loopback.rs` runs the client over TCP, through `exchange` and through the sans-I/O calls on a non-blocking
socket (1 and 4096 octets a turn). Every socket has a time-out.

* Against this crate's `Session` driven over a socket: `GET`, `HEAD`, ranges, `416`, `304`, `404` and an empty file on
  one accepted connection; `Connection: close` and refused content, after which the server's side is closed.
* Against hand-written servers: every fixture written an octet at a time; large chunked bodies; interim responses with
  and without `Expect`; closes inside the head, the length, a chunk and the trailers; a close-delimited body; junk with
  the response and after it; a closed idle connection; a server that stops; an early refusal.

It found no fault in the framing or reuse logic. Two limits of `exchange` are now documented on it, and both follow from
writing the request before reading from a plain `Read + Write`:

* An early response from a server that stops reading the content is lost: the write times out (or is reset) first.
  RFC 9112 9.5 paragraph 5 says a client SHOULD watch for it. The sans-I/O calls can, and a test shows both sides.
* Octets that arrive while the connection is idle are not noticed until after the next request is written. Junk is
  then a bad status line, but a whole, late, second response would be read as the answer, against 9.2 paragraph 3.
  A caller can look (`TcpStream::peek`, or an idle read fed to `feed`, which refuses it).

## Mutation sweep: line folding

`cargo-mutants` 27.1.0 with `--in-diff` (the lines of `client.rs` changed for folding) on a copy outside the
repository, running the three client suites: 9 mutants, **7 caught, 2 did not compile, 0 survived.**

Hand-written, one at a time, all caught:

| Removed or changed | Failing test (first) |
|---|---|
| Whitespace before the first field skipped instead of refused | `hostile_client_whitespace_before_the_first_field_is_refused` |
| Continuation octets not checked | `hostile_client_a_fold_hides_no_bad_octet` |
| Fold not recorded; fold not ending reuse | `a_fold_in_any_head_ends_reuse` |
| A fold in an interim head forgotten | `a_fold_in_any_head_ends_reuse` |
| No SP for a fold; continuation text dropped | `obsolete_line_folds_in_a_response_are_replaced_by_sp` |
| No final trim; continuation not trimmed; only SP or only HTAB starting a fold | `obsolete_line_folds_in_a_response_are_replaced_by_sp` |
| Continuation lines counted as fields | `hostile_client_folded_heads_stay_within_the_limits` |
| Non-token coding name accepted | `hostile_client_faulty_framing` |

And against the loopback suite alone, to see that it can fail: a length that never completes (timed out), a close not
ending a close-delimited body, a mid-body close completing a response, only `100` treated as interim, the connection
kept after an I/O failure, idle data accepted, and unsent content not ending reuse.

## Not verified

* No interoperation with a TLS library (third-party HTTP servers: see the interoperation section below, 2026-12-25).
  The loopback suite's own peers are this crate's `Session` and scripted octets, and the DNS over HTTPS exchange uses
  canned octets from RFC 8484.
* The loopback suite has been run on Windows and, in CI and under WSL2, on Linux (`evidence-options.md`); not on macOS.
* The seeded damage test is not coverage-guided fuzzing.

## After the first consumer's trial (2026-12-13)

A consumer prototyped against commit aba68df and reported seven things; the client was changed before release. Read
again through primarysource: RFC 9112 sections 2.2, 2.3, 3.2, 4, 6, 7, 8, 9.2, 9.5 and 9.8 and its errata; RFC 9110
sections 2.5, 4.1 and 10.1.4; RFC 3986 sections 2, 3.2.2, 3.3 and 3.4. RFC 9931, which now updates RFC 9112, is about
optimistic protocol switching; the client sends neither `CONNECT` nor `Upgrade`.

| Finding | Resolution | Tests (first) |
|---|---|---|
| A reset left no way to know whether a response had started | `response_started`, `abort`; `exchange` aborts on a stream failure, so `finish` then returns the error | `abort_never_completes_a_body_and_says_how_far_it_got` |
| `feed(data)?` lost a response followed by junk | No error while a complete response waits; `failure` shows it | `a_complete_response_is_not_lost_to_what_follows_it` |
| No deadline against an octet at a time | `exchange_with`, checked before every write, flush and read | `exchange_with_stops_a_server_that_sends_an_octet_at_a_time`, `a_deadline_in_exchange_with_ends_a_server_that_dribbles` |
| A request could not be checked without sending | `RequestSpec::validate` | `validate_refuses_what_send_request_refuses` |
| Loose targets | origin-form exactly | `a_target_holds_exactly_the_characters_of_origin_form` (all 128 ASCII octets, path and query) |
| Other transfer codings left applied | refused (above) | `chunked_is_the_only_transfer_coding_accepted` |
| `ClientLimits.chunked.max_body` dead | the framing bounds are fields of `ClientLimits` | `hostile_client_chunked_framing_limits_are_the_callers` |
| No HTTP version on `Response` | `Response::version` | `the_response_says_which_version_it_is` |
| A copy loop for one TLS write | `pending_transmit`, `advance_transmit` | `pending_transmit_is_borrowed_and_advanced_without_a_copy` |
| `HTTP/1.1 200` refused | accepted (above) | `any_reason_phrase_and_minor_version_are_accepted` |

Of the two limits of `exchange`: an early answer is now read when writing fails after the head has left. It is still not
heard from a server that keeps the connection open and stops reading if the stream has no write time-out, and octets
waiting on an idle connection are still not looked for: `Read` cannot say what is waiting without blocking, and
`std::net` is not allowed in `src/`. Both take the sans-I/O calls.

### Mutation sweep of the changed lines

`cargo-mutants` 27.1.0 with `--in-diff` on the changed lines of `client.rs`, in a copy of the workspace outside the
repository, running the three client suites with a 60 s time-out: 74 mutants, **57 caught, 10 did not compile, 7 timed
out, 0 survived.** The time-outs are loops that cannot end: `pending_transmit` never empty (two), `poll_transmit`
always 1, `feed` looping on `||`, `step` consuming nothing, and every write error retried (two).

Hand-written, one at a time, 33 mutants: 31 fail a test and 2 hang (`feed` going on after a failure; no `check` before
a read, where two tests failed before the hang). None survived. They removed or changed: the reset and the setting of
`response_started`; `abort` keeping an earlier failure and telling an idle connection apart; the error held back while a
response waits; `finish` ending reuse; each rule of the target; the status line's tail and the version; each refusal of
a transfer coding; each of the six chunked limits; listening after a failed write, its guard, its end of reuse and its
cancellation; the abort on cancel and on a stream failure; the piecewise write; each `check`; `Interrupted` and a write
of nothing.

## Content to a sink, and a whole-exchange deadline

`client::exchange_to` (`src/client/stream.rs`) and `client::Deadline` (`src/client/deadline.rs`), tested by
`tests/client_stream.rs`, `tests/client_deadline.rs` and one unit test in `stream.rs` that looks at what the connection
still holds. Both suites were first run against pass-through stubs (`exchange_to` buffering as `exchange` does,
`Deadline` never expiring): all six sink tests and both expiry tests failed.

To make the cap independent of `ClientLimits::max_body`, the connection now counts content in `u64`: a private per-call
cap, and a private count of what has been handed to the sink. `exchange_with` and `exchange_to` share one loop.

Broken once, one at a time, then reverted:

| Removed or changed | Failing tests |
|---|---|
| `deliver` keeping what it has written (`response.body.clear()` gone) | `delivered_content_is_not_kept`, `a_body_far_over_max_body_reaches_the_sink_in_bounded_pieces`, `the_cap_is_accepted_at_and_refused_one_over_in_every_framing`, `a_deadline_ends_a_streamed_body_that_dribbles` |
| The cap not reduced by what has left for the sink (close-delimited content) | `the_cap_is_accepted_at_and_refused_one_over_in_every_framing` |
| `Deadline::flush` not checking the time | `an_expired_deadline_stops_before_every_kind_of_call` |

Not verified: no run over TCP or TLS for either; memory is shown by the size of what is held and written, not measured
with an allocator; a body over 4 GiB, or a 32-bit target, was not run. No mutation sweep was run on these lines.

## Redirects (2026-12-21)

`src/uri.rs` and `src/redirect.rs`; tests `tests/uri.rs` (7) and `tests/redirect.rs` (11), public API only. The sections
read are listed in `rfc-map.md`. `client.rs` is not changed.

The two test files were written before the two modules but were not run against a stub first: that they can fail is
shown by the mutations below, each applied alone, run against both suites and reverted.

| Mutant | Change | Result |
|---|---|---|
| M1 | `300` followed too | caught |
| M2, M3 | `POST` kept on `301`/`302`; changed on `307` | caught |
| M4 | `303` changes `HEAD` to `GET` | caught |
| M5, M6 | content, or content fields, kept when the method changes | caught |
| M7 to M9 | credentials kept across origins; `Proxy-Authorization` or a caller's field forgotten | caught |
| M10 | `https` to `http` allowed | caught |
| M11 | one redirect more than the limit | caught |
| M12 | second `Location` ignored | caught |
| M13 | fragment not inherited | caught |
| M14 | `Location` length not checked | **survived at first**: the resolved-length check covered every test case. A `Location` of dot segments longer than the limit that resolves to a short URI was added to `hostile_redirect_uris_are_bounded`, which then failed under M14 |
| M15, M16 | resolved length not checked; predicate ignored | caught |
| M17 to M19 | dot-segment step C, query inheritance, merge with an empty base path | caught |
| M20 to M23 | userinfo, empty host, host case, scheme in the origin | caught |
| M24, M25 | one hex digit after `%` accepted; a `//` path written without authority | caught |

Not verified at the time: a redirect from a third-party server (since done, see the interoperation section below);
these suites run `follow` over `ClientConnection` with canned octets only.

## The sink, the deadline and redirects over loopback (2026-12-24)

`tests/client_loopback_features.rs` runs `exchange_to`, `Deadline` and `redirect::follow` over TCP on 127.0.0.1, on
Windows 11. It takes the place of the "no run over TCP" notes of the two sections above; TLS is still not run.
No fault was found in the library.

* `exchange_to`: each framing whole, four responses on one kept connection and a fifth ending at the close; a length, a
  chunk and a missing last chunk cut short (`Truncated`, the sink holding exactly the part); a reset during a
  close-delimited body (an I/O error, not completion); one over the cap in each framing.
* `Deadline`: a silent server is ended by the socket's time-out, and `passed` is then false even when the limit is by
  then behind, since no later call is made; a dribbled head, a dribbled body and a slowly read request are ended by the
  deadline; after it has passed nothing more reaches the server.
* `redirect::follow`, two listeners, one connection each: the credentials and a named field do not reach the other
  origin and do not return with the request to the first; the hop limit; a refused target is never connected to; method,
  content, `Content-Type`, `Digest` and `Authorization` as the server receives them for 301, 302, 303, 307 and 308.

Measured with `--release -- --ignored`, times from one run:

| Body | Result |
|---|---|
| 536870915 octets, `Content-Length` | whole, 0.25 s |
| 536870915 octets, 64 KiB chunks, default limits | whole, 0.23 s |
| 536870915 octets, close-delimited | whole, 0.21 s |
| 268427264 octets (32767 chunks of 8 KiB), default limits | whole |
| 268427265 and 268435456 octets in 8 KiB chunks, default limits | `OverheadExceeded` |
| 536870912 octets in 8 KiB chunks, `max_chunk_overhead` 524293 | whole, 0.95 s |

Peak working set of the test process, client and server together, sampled every 20 ms: 5.4 MiB for the first three and
5.6 MiB for the 8 KiB rows.

Broken once, one at a time, then reverted:

| Removed or changed | Failing tests |
|---|---|
| Credentials kept across origins | `credentials_go_to_their_own_origin_only_and_do_not_come_back`, `method_and_content_on_the_wire_follow_the_status` |
| `Deadline::read` not checking the time | `a_deadline_ends_a_server_that_dribbles_a_head_or_a_body`, `a_deadline_ends_a_request_that_is_read_slowly` |
| A connection reset taken as an orderly close | `a_reset_never_completes_a_close_delimited_body` |

The second row first ran without end, the dribbling server having no limit of its own; it now stops after 500 octets.
The stalled-server test first timed its limit from the connect and failed three times, with limits of 50 and 250 ms:
`passed` was true, which takes a second read begun after the limit, so the first answer had been slow on a busy machine
(inferred; thirty logged runs did not show it). The clock now starts when content reaches the sink.
`Deadline::passed` returning true always fails that test.

Not verified at the time: TLS; a third-party server (since done, below); Linux and macOS for this suite; a body over 4 GiB or a 32-bit target; a
redirect from `https`. No mutation sweep was run.

## The whole suite on Linux (2026-12-25)

Run under WSL2 (kernel 6.6.87.2) from a clone inside the Linux filesystem, with the target directory beside it and
`CARGO_NET_OFFLINE=true`. It takes the place of "Linux ... for this suite" in the section above; macOS is still not run.

| Distro | rustc | clippy |
|---|---|---|
| Ubuntu 26.04.1 LTS | 1.101.0 (4fe83d837 2026-12-22) | 0.1.101 |
| Arch Linux | 1.100.1 (20ddd0171 2026-11-25) | 0.1.100 |

On each, at e7e8cce and again at cc762b4: `cargo test` 621 passed, 0 failed, 2 ignored; `cargo test --release --
--ignored` 2 passed; `cargo clippy --all-targets -- -D warnings` clean.

Then `client_loopback`, `client_loopback_features`, `client_stream`, `client_deadline` and the CLI's `cli` and `serve`
were repeated: 30 times in debug and 30 in release, then 20 of each beside 64 busy loops on 32 logical processors, and
the two ignored tests 5 times. At e7e8cce 7 of the 200 runs failed (the ignored ones not counted), on both distros; at
cc762b4 none did. Both faults were in the tests, and the library is not changed.

| Test | Failed | Cause |
|---|---|---|
| `a_deadline_ends_a_request_that_is_read_slowly` | 6 | The 400 ms limit began before `send_request` copied the 64 MiB body. An instrumented copy saw the first call on the stream after 418 and 437 ms in failing runs (119 ms with the test alone), so nothing was sent and the server read a bare close |
| `a_deadline_in_exchange_with_ends_a_server_that_dribbles` | 1 | The 200 ms limit began with the request and ran out before a response octet had arrived (`response_started` false) |

The first limit now begins at the first call on the stream, the second at the first octet of the response. A sleep put
before the exchange reproduced each failure at the same assertion, and the changed tests pass with it in place. Each
still fails when broken: the first with `Deadline` never expiring, the second with `response_started` always false.

Not covered: a Linux kernel outside WSL2; the MSRV (1.85) on Linux; `cargo fmt` and `cargo doc` on Linux; TLS; a
32-bit target. `a_deadline_ends_a_server_that_dribbles_a_head_or_a_body` still counts its 1 s from the connect; it did
not fail here.

## Interoperation with third-party implementations (2026-12-25)

`crates/httpkit/tests/interop.rs` and the peer programs in `tests/interop/`. Every test is `#[ignore]`d, since each
needs another runtime; the file's documentation says how to run them. They are left out of the published crate.
Loopback only; nothing was installed or downloaded. The server under test is `conn::Connection` behind a socket
(`tests/interop/server.rs`), not `Session`.

| Peer | Version | Its client, this server | This client, its server |
|---|---|---|---|
| curl (Windows) | 8.23.0, Schannel | passed | |
| curl (Git for Windows) | 8.19.0 | passed | |
| curl (Arch under WSL2) | 8.23.0, OpenSSL | passed | |
| Python `http.client`, `urllib`; `http.server` | 3.14.3 on Windows, 3.14.10 under WSL2 | passed | passed |
| Node `http`, `fetch`; `http` server | 25.9.0 on Windows, 22.23.5 under WSL2 | passed | passed |
| Java `HttpClient`; `com.sun.net.httpserver` | 26.0.1 | passed | passed |
| .NET `HttpClient`; Kestrel; `HttpListener` (http.sys) | SDK 10.0.403, Windows 11 26300 | passed | passed (both servers) |
| .NET Framework `HttpWebRequest` (PowerShell 5.1.26100) | Framework 4.8 | passed | |
| Go `net/http` (under WSL2, both ends) | 1.27.4 | passed | passed |

**Their clients against this server:** `GET`, `HEAD`, connection reuse, chunked and 8 MiB responses, 4 MiB uploads by
length and chunked, `Expect: 100-continue`, `301`-class redirects followed by the client (`302`, `303`, `307`, `308`;
`urllib` will not repeat a `POST` on `307`), `204`, `304`, `404`, and refusals `403` on the head, `413` and, where the
client can send it, `417`. curl also: HTTP/1.0 with and without `Connection: keep-alive`, absolute-form as to a proxy,
`OPTIONS *`, `501` for `CONNECT` and for `gzip, chunked`, `431`, and a `403` and a `413` heard although the content was
already on its way (with `Timeouts::drain_bytes` raised to 16 MiB; at the default 64 KiB one run with curl 8.19.0
lost the answer to a refused 8 MiB upload). Node sent a request trailer, which arrived in `Event::End`. Pipelining: of these clients only
`HttpWebRequest` does it; six requests queued behind a slow one were read from the socket together and answered in order.

**This client against their servers:** all of the above in the other direction through `exchange`; `exchange_to` with
8 MiB bodies, by length and chunked, and a cap one octet under; a caller that sends the head, waits, and then sends or
withholds the content; `redirect::follow` with `Location` from each server, and its limit on a loop; `Deadline` against
a dripping chunked body; refusals `BodyTooLarge`, `TooManyFields`, `HeadTooLarge` and `UnsupportedTransferCoding`.
Close-delimited content was read from the Python and Node servers only. Trailers were real ones from Python, Node and
Go; Kestrel and the JDK server write none on HTTP/1.1.

What the servers would not write themselves was framed by the peer program, so it is not evidence about that
implementation: all chunked framing from `http.server` (it has no chunked writer), and the `gzip, chunked` field
everywhere (no server compressed anything).

The tests were seen to fail: no `100 Continue` queued in `conn.rs` (the curl test), a `HEAD` response read as having
content in `client.rs` (this client against Python), and `Pipelined` off in the PowerShell client, each reverted.

**No defect in the library was found.** curl 8.19.0 sends `Content-Length` beside a caller's
`Transfer-Encoding: gzip, chunked`, with content that is not chunked; the server answered `400`, as it should.
Two things it does not do showed up:

* **An early answer to a large upload is often lost.** With `exchange`, `POST`s to a server that answers `403` and
  closes without reading (a throwaway run, three of each, Windows): at 100 000 octets the `403` was read every time
  from all five servers that run on Windows here; at 8 MiB it was read from Kestrel and `HttpListener` and lost to a
  reset from Python, Node and Java; at 64 MiB it was read from `HttpListener` only. This is the limit already stated on
  `exchange`. The sans-I/O calls, reading while sending, are the way round it.
* **A sans-I/O caller waiting on `100-continue` cannot tell what it got.** `response_started` is true for a `100` and
  for the head of a final response whose content has not all arrived, and nothing else says which. A caller that takes
  it for the former sends content after a refusal, which RFC 9110 section 10.1.1 means it to be able to avoid. The
  harness reads the status off the wire. Saying it in the API (the number of interim responses, or the status of the
  head in hand) is a design choice, not made here.

Not verified: TLS; macOS; Go and Linux curl against a Windows process (both ends ran inside WSL2); Perl's
`HTTP::Daemon` and `HTTP::Tiny`, installed with Git and not tried; `Session` against a third-party client (since done, see the next section); a body over
8 MiB as a success; HTTP/1.0 servers; request pipelining from any other client; time limits of `conn` (`on_time` is not
driven by the harness). One earlier full run on a loaded machine had three client suites (Kestrel, Java, Node) fail at
`TcpStream::connect` to the peer; the error was not captured and it did not recur.

## `httpkit serve` against third-party clients (2026-12-27)

`crates/httpkit-cli/tests/interop.rs` and the client programs in `tests/interop/`. Every test is `#[ignore]`d. The built
`httpkit serve` binary, and so `Session` over `DirProvider`, is started on `127.0.0.1:0` over a fresh temporary
directory. Beside the served directory are marker files that no response may contain, and inside it a junction that
leads to one of them.

```text
cargo test -p httpkit-cli --test interop -- --ignored --test-threads=1
```

Run on Windows 11 (build 26300), every peer passed:

| Peer | Version | Cases |
|---|---|---|
| curl | 8.23.0 (`System32`), and 8.19.0 (Git, by `HTTPKIT_CURL`) | GET, HEAD, `-r`, `-C -`, `--etag-compare`, `-z`, `-R`, keep-alive by `num_connects`, HTTP/1.0 keep-alive, `OPTIONS *`, refusals, a 4 MiB `-T` with and without `Expect`, hostile paths with `--path-as-is` |
| Python `http.client` and `urllib` | 3.14.3 | the shared list: GET, HEAD, names, ranges, resume, 416, conditionals, `OPTIONS`, refusals, hostile paths |
| Node `http` and `fetch` | 25.9.0 | the shared list, and `fetch` |
| `java.net.http.HttpClient` | 26.0.1 | the shared list; 36 of the hostile paths fit in a `URI` |
| .NET `HttpClient` | SDK 10.0.403 | the shared list; hostile paths as written and as `Uri` rewrites them |
| Windows PowerShell `HttpWebRequest`, `Invoke-WebRequest` | 5.1.26100 | the shared list; hostile paths as .NET Framework rewrites them |
| BITS (`Start-BitsTransfer`) | of the same Windows | download, an empty file, a name with a space, two 404s |

Every client but BITS has its first four requests checked against the server's log for one connection. BITS sends
`HEAD`, then a `GET` of the whole file (none for the empty file), and the log showed one connection for all its jobs.

With the containment check of `DirProvider::locate` removed, the curl, Python and Node tests failed, each showing the
marker fetched through the junction. The check was then restored.

No defect was found in the library or the CLI. What a user of these clients will see, all of it as designed:

* **A resume that sends `If-Range` starts over.** `DirProvider`'s entity tag and date are weak, and `If-Range` needs a
  strong validator (RFC 9110 section 13.1.5), so the answer is `200` with the whole file, whichever of the two the
  client echoes. `Range` alone (`curl -C -`, `AddRange`) resumes with `206`.
* **`If-Match` with the server's own tag is `412`**, for the same reason.
* `curl -C -` on a complete file gets `416` with `Content-Range: bytes */LENGTH` and exits successfully.
* **Names are matched as the volume matches them**: `/INSIDE.TXT` returns `inside.txt` on NTFS. `sandbox` documents
  case collisions as not defended.

Not verified: 8.3 short names (the test volume generates none); a file symbolic link (needs a privilege; only a junction
was made); Linux and macOS; a browser; any client under WSL, whose network does not reach the Windows loopback address
as configured here; `Invoke-WebRequest -Resume` (PowerShell 7 is not installed); the server's time limits.
