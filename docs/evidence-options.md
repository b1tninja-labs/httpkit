# Evidence: `res.options`, `resp.chunked`, and the loopback suite on Linux

## Sources

Read through the primarysource MCP server on 2026-12-14: RFC 9110 sections 7.1, 8.3, 8.6, 9.3.2, 9.3.7, 10.2.1,
13.2.1, 14.2 and 15.5.6; RFC 9112 sections 3.2.4, 6.1, 6.3, 7.1, 8 and 9.3. RFC 9110 has no erratum on 9.3.7.

## `res.options` (decision D8)

What the text says:

* `*` applies to the server in general and is a ping; any other target asks about that resource (9110 9.3.7 paragraphs
  2 and 3). Asterisk-form is for `OPTIONS` only (9112 3.2.4 paragraph 1).
* A successful answer SHOULD carry fields such as `Allow` (9.3.7 paragraph 4). Preconditions MUST be ignored (13.2.1
  paragraph 2), and `Range` is for `GET` only (14.2 paragraph 4).
* **Content.** A client that sends content MUST send a valid `Content-Type`, and the specification defines no use for
  the content (9.3.7 paragraph 6). That MUST binds the client; nothing tells the server to check it. What binds the
  server is that it reads the whole content or closes (9112 9.3 paragraph 7). So content on `OPTIONS` is treated as on
  `GET`: refused with a close under `BodyPolicy::Refuse`, read and discarded under `BodyPolicy::Drain`.

Choices:

* No file is looked up and the path is not put through the sandbox, so `/`, a directory, a missing file and a path with
  dot segments all get the same `200`. A target the parser rejects is still `400`.
* `Allow` is `GET, HEAD, OPTIONS`, on the `200` and on every `405`: a `405` must list the methods currently supported
  (9110 15.5.6 paragraph 1).
* `Method` is a public exhaustive enum, so `Session` parses the head as the `GET` it otherwise matches, with `*`
  replaced by `/`. The head limit is checked on the bytes that arrived. `parse_head` still refuses `OPTIONS` with
  `MethodNotAllowed`; a program that calls it directly sees no change.

### Found on the way: content parsed as the next request

Under `BodyPolicy::Drain`, `GET /dir/` with `Expect: 100-continue` was answered `404` keep-alive from the head alone,
the content was never read, and it was then parsed as the next request (9112 9.3 paragraph 7). Present at bc66e4e.
Fixed by closing. Test: `tests/bodies.rs::a_directory_refused_before_100_continue_closes_and_never_parses_the_content`,
seen failing before the fix.

## `resp.chunked`

`FileInfo::unknown_length()` (`FileInfo` is `#[non_exhaustive]`, so the new field breaks no caller). The session asks
`read_at` for successive pieces until `Ok(0)`, through a buffer of 8 KiB, one chunk a read.

* HTTP/1.1: `Transfer-Encoding: chunked`, connection persists. HTTP/1.0: no `Transfer-Encoding` (9112 6.1 paragraph
  13), no `Content-Length`, `Connection: close` even if keep-alive was asked for.
* `HEAD` has the fields `GET` would have (9110 9.3.2 paragraph 2), so to HTTP/1.0 it closes too. Nothing is read.
* `Range` is ignored and `Accept-Ranges` is not sent. Preconditions are evaluated as for any file.
* A `read_at` error aborts. No last chunk is written, so an HTTP/1.1 client sees an incomplete message (9112 8
  paragraph 4). **To HTTP/1.0 an orderly close is indistinguishable from the end** (6.3 paragraph 3): the caller
  learns of the failure from `poll_transmit` and should reset if it can.
* `read_at` cannot say "not yet". A producer that is not ready must block; there is no suspended state.

## Mutations

Each applied alone, the named suite run, the source restored.

`tests/options.rs`, 8 of 8 caught:

| Mutant | First failing test |
|---|---|
| No `OPTIONS` answer; `Allow` without `OPTIONS`; `*` not rewritten | `res_options_asterisk_and_any_path_are_200_with_allow_and_nothing_is_looked_up` (among others) |
| Head limit checked on the rewritten copy | `res_options_head_limit_counts_the_bytes_that_arrived` |
| `Expect` judged by the sandbox | `res_options_content_is_refused_by_default_and_discarded_under_drain` |
| Never closes; keep-alive not confirmed | `res_options_follows_the_connection_rules` |
| Asterisk-form rewritten for `GET` too | `res_options_heads_are_held_to_the_same_rules_as_get` |

`tests/resp_chunked.rs`:

13 mutants: 12 fail a test and 1 hangs. None survives. Two survived the first run and the tests were strengthened:
honouring `Range` was invisible while `len` was 0, and a read failure taken for the end looped without failing.

| Mutant | Failing test (first) |
|---|---|
| `unknown_length` not marking the length unknown; no last chunk; data not framed | `resp_chunked_http_1_1_frames_each_read_and_keeps_the_connection` (among others) |
| `chunked` sent to HTTP/1.0; no close for HTTP/1.0; its keep-alive kept | `resp_chunked_http_1_0_is_delimited_by_the_close_even_when_it_asks_to_stay` |
| `Range` honoured | `resp_chunked_range_is_ignored_and_preconditions_are_not` |
| A read failure ending the content; the offset not advancing | `resp_chunked_a_read_failure_never_looks_like_the_end` |
| Content after a refused head | `resp_chunked_a_refused_header_sends_none_of_the_content` |
| A chunk larger than 8 KiB | `resp_chunked_large_content_is_read_whole_by_the_client` |
| Content sent to `HEAD` | `resp_chunked_head_has_the_fields_of_get_and_reads_nothing` |
| Close-delimited content never ending on `Ok(0)` | hangs: `poll_transmit` cannot return |

## The loopback suite on Linux

`client_loopback.rs` has no platform gate and was already running on Linux: CI is `ubuntu-latest`, and the log of the
run for bc66e4e shows 15 of 15 passing in both the `check` and the `msrv` job. The sentence in `evidence-client.md`
saying it had only run on Windows was written from the local runs, and is corrected.

On Windows, one full run among several made in quick succession failed three of the CLI's `serve` tests with
`AddrInUse` (error 10048) on `connect`, and one earlier run failed two loopback tests whose messages were not kept.
The loopback suite then passed 15 times alone and the whole suite twice.

Also run here on 2026-12-14, on the code with the two features: Arch Linux under WSL2 (kernel 6.6, cargo 1.100.1),
the whole `cargo test` passed, and the loopback suite passed 30 times out of 30.

Not verified: a Linux kernel outside WSL2, macOS, a real network interface, and Rust 1.85 on Linux (CI's `msrv` job
covers that once the branch is pushed).
