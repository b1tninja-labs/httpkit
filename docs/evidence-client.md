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
* A final transfer coding other than `chunked` is read to the close and left applied (6.3 item 4).
* A `Transfer-Encoding` value with a double quote is refused, so a quoted comma cannot make the last coding look like
  `chunked`.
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

* No interoperation with a third-party server or TLS library: loopback peers are this crate's `Session` and scripted
  octets, and the DNS over HTTPS exchange uses canned octets from RFC 8484.
* The loopback suite has been run on Windows only.
* The seeded damage test is not coverage-guided fuzzing.
