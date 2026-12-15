# Evidence for the general server connection, `httpkit::conn`

Written 2026-12-14. `ROADMAP.md` was not edited; the verdicts are a recommendation for whoever flips the rows. For
`conn` this file supersedes what `evidence-bodies.md` says about `body.stream` and `body.incomplete`, and what
`evidence-conn.md` says about `conn.expect`.

Read through the `rfc_*` tools on 2026-12-14: RFC 9110 sections 7.4, 8.6, 9.3.6, 10.1.1, 15 (15.1, 15.2 and the
section titles), 15.3.6, 15.5.14; RFC 9112 sections 3.2.2, 3.3, 4, 6.1, 6.3, 8, 9.3, 9.7.

## Verdicts

Tests are in `crates/httpkit/tests/conn_api.rs`; a name ending in `*` stands for every test with that prefix.

| Row | Verdict | Tests | Mutants |
|---|---|---|---|
| `conn.api` | claimable | `conn_api_*` | A01-A28 |
| `body.stream` | claimable; the limit is `ConnLimits::content.max_body`, not `Limits::max_body` | `body_stream_*` | S01-S11 |
| `body.incomplete` | claimable | `body_incomplete_*` | I01, I03-I12 |
| `conn.tls.seam` | claimable | `conn_tls_seam_*`; the doc test of `src/conn.rs` | T01-T05 |
| `conn.expect` | claimable with the wording below | `conn_expect_*`; `conn_proto.rs::conn_expect_*`; `bodies.rs::conn_expect_values` | X01-X09 |
| `resp.length` | claimable through `conn`, if wanted (not asked for) | `conn_api_respond_frames_by_method_status_and_version`, `conn_api_streamed_responses_are_chunked_counted_or_closed` | A10-A12 |
| `resp.chunked` | claimable through `conn`, if wanted (not asked for) | `conn_api_streamed_responses_are_chunked_counted_or_closed` | A13, A14, A21 |

For `resp.length` through `conn`: the length of a `HEAD` response is the one the program gives, so "equal to what
`GET` would send" is the program's to keep.

### Proposed wording for `conn.expect`

> `conn.expect`: in `conn`, and in `Session` under `BodyPolicy::Drain`, an `Expect` member other than `100-continue`
> on an HTTP/1.1 request is `417`, and the connection stays open only if the request has no content; `100-continue`
> with content is answered `100 Continue` (`resp.interim`), which `conn` queues when the program first asks for the
> content and omits when the program answers first (the unread content then closes the connection); `Expect` on an
> HTTP/1.0 request is ignored. `Session` under `BodyPolicy::Refuse` does not look at `Expect`.

Anchor: RFC 9110 10.1.1 paragraphs 5, 13 to 16. Paragraph 5 makes `417` a MAY, which is why the default `Session`
policy was left alone.

## Choices

- **Methods.** `Method` is unchanged. `conn` has its own `RequestHead` whose `method` is the token as received. The
  head parser is the same one: `request::parse_parts` takes the method classification as an argument.
- **One set of rules.** Head parsing, framing (`body::framing_of`), expectation, chunked decoding, chunked encoding,
  the head writer and `Timeouts` are shared with `Session`. The head delimiting (`request::delimit_head`) and the
  deadline arithmetic (`lifecycle::deadline`) are copies of code inside `session.rs`, which this change did not
  touch; `Session` should call them. `conn_api_refusals_are_byte_for_byte_those_of_a_session` holds the two together.
- **Scheme.** An absolute-form target must name `https` on `Transport::Secure` and `http` on `Transport::Plain`
  (`smug.host-absolute`, RFC 9112 section 3.3). The TLS first-octet refusal applies to `Plain` only.
- **`CONNECT`** is `501`: a 2xx to it would be read as a tunnel (RFC 9112 section 6.3 item 2). `OPTIONS *` is delivered
  with the path `*`, and `*` with any other method is `400` (RFC 9112 section 3.2.4, read 2026-12-14; it was `400` for
  every method until then). Tests `conn_api_options_asterisk_is_delivered_to_the_program` (failed against the parser
  without the change) and `conn_api_asterisk_form_is_400_for_every_other_method_and_spelling` (failed with the method
  check removed).
- **An answer before `End`** of a request with content discards the rest and closes (RFC 9112 section 9.3 paragraph
  7). There is no full duplex.
- **Time.** The body limits run while the program is slow to take content. Content that has all arrived has no
  deadline when its length is known; for chunked content, take events before calling `on_time`.

## Bounded memory

Input held is at most `ConnLimits::input_window` while content arrives (bytes that came with the head: up to
`max_head + 1`), and `max_head + 1` otherwise; one piece is no larger than what was held; trailers are bounded by
`ChunkedLimits`; `write_body` holds `output_window` plus chunk framing. `respond` holds what the program passed.
`body_stream_is_bounded_by_the_window_and_pushes_back` puts 1 MiB through 128 octets under both framings. Every
fixture is run at every split, a byte at a time and through a one-octet window; the seeded mutation loop
(`HTTPKIT_FUZZ_ITERATIONS`, also run at 200000) compares a narrow, cut-up run with a whole one.

## Mutation run

One expression per mutant in a copy of the workspace outside the repository, then
`cargo test -p httpkit --test conn_api` (T04 also against the doc test). All 64 listed mutants failed at least one
test. Three survived the first run (the early answer under a content deadline, and twice the answer before `End` of
a bodiless request); the tests for them were added. A fourth, a second condition on the end-of-stream check in
content, could never be false; it was removed.

| Ids | What was broken |
|---|---|
| A01, A02 | `CONNECT` delivered; the method rewritten |
| A03 | a further request read before the response was taken |
| A04-A06 | a refusal that keeps the connection, answers `HEAD` with content, or differs from `Session`'s |
| A07-A09 | status range, reserved fields, content given to `start_response` |
| A10-A14 | framing by status, method and version |
| A15-A18 | when a response closes; reading stopped by an early answer; the HTTP/1.0 confirmation |
| A19-A22 | over and under the announced length, the last chunk, the output window |
| A23-A26 | close and next request while a response or `End` is outstanding |
| A27, A28 | the staged close and its byte bound |
| S01-S11 | input windows, `max_body` under both framings, lengths counted, content removed, trailers, data ahead of a fault |
| I01, I03, I04, I10 | end of stream in content and in a head; never a half content ended |
| I05-I07, I11, I12 | which waits have deadlines, the minimum rate, no restart per piece, `HEAD`, idle |
| I08, I09 | the program told of a timeout and of a write stall |
| T01-T05 | the TLS octet by transport, the scheme by transport, the transport reported |
| X01-X04 | when `100 Continue` is sent, and once |
| X05-X08 | `417` and when it keeps the connection |
| X09 | `100 Continue` sent before the program could answer |

## OPTIONS with an absolute-form target and an empty path

RFC 9110 section 4.2.3 paragraph 4 says an empty path is equivalent to `/` only "when not being used as the target
of an OPTIONS request"; RFC 9112 section 3.2.4 paragraph 5 says an absolute-form `OPTIONS` with an empty path and no
query is the server-wide request, forwarded as `OPTIONS *`. So `conn` delivers the path `*` for it, and `/` for
`OPTIONS http://host?q` (a query is outside that paragraph) and for every other method.

Broken once: before the change, `tests/conn_api.rs::conn_api_options_absolute_form_with_empty_path_is_the_server_wide_request`
failed on its first row (`OPTIONS http://h:81`: left `("/", None)`, right `("*", None)`); it passes with
`parse_target` told that the method is `OPTIONS`. The rows for `GET`, `HEAD`, `http://h/` and the query form hold
the behaviour that did not change.
