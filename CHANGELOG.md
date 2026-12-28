# Changelog

## Unreleased

- `client::exchange_to`: an exchange whose response content is written to a `std::io::Write` sink as it is decoded,
  under a cap given with the call (it takes the place of `ClientLimits::max_body` for that exchange). Returns
  `Streamed`; fails with `StreamError`, which tells a sink failure from a failed exchange. A body cut short is an error.
- `client::Deadline`: a `Read + Write` wrapper that fails with `TimedOut` once a caller-supplied closure says time is
  up, asked before every read, write and flush. It reads no clock and cannot interrupt a blocked call.
- `redirect` module: following `301`, `302`, `303`, `307` and `308` without I/O (`Redirect`, `RedirectPolicy`, `Step`,
  `NextHop`, `RedirectError`), and `follow` over a closure that performs one exchange. A hop limit, a caller predicate
  over the next absolute target, `Authorization`, `Cookie`,
  `Proxy-Authorization`, common key fields such as `X-API-Key`, `Referer` and `Origin` removed when the origin changes,
  no `https` to `http` unless asked, method and content changed as RFC 9110 15.4 allows or requires. Content is not sent to another origin
  unless `RedirectPolicy::allow_cross_origin_content` says so (`RedirectError::CrossOriginContent`).
- `uri` module: a strict parser for `http` and `https` URIs (`HttpUri`, `Scheme`, `UriError`) and RFC 3986 section 5
  reference resolution (`resolve`, `HttpUri::join`).
- `client::exchange_to`: after a sink failure the connection holds no response to take. **Behaviour change** to an
  unreleased function: a response that had ended when the sink failed stayed for `poll_response`, its body holding
  only the content the sink had not taken.
- `Debug` no longer prints what should not be logged: the values of credential fields (`Authorization`,
  `Proxy-Authorization`, `Cookie`, `Set-Cookie` and common key fields, names compared without regard to case; for a
  `Redirect` also those named to `sensitive_header`), the query, fragment and userinfo of targets and of `Location`,
  `Content-Location` and `Referer`, the userinfo of a `Host` field, and content and buffered octets, which are shown as a length. `ResponseError`, from
  `encode_head`, redacts the same field values in its message. **Behaviour change** to output text only.
  `HttpUri`'s `Display` is the URI itself and is unchanged.
- Additions only to the public API: no item or trait implementation is removed.
- `ResponseError` from `encode_head` escapes the field name it refused, so a name holding a line break or another
  control character cannot add lines to a log.

## Unreleased (0.2.0)

## 0.2.0 - 2026-12-21

- The library denies the constructs that can panic (indexing, slicing, unchecked arithmetic, `unwrap`, `expect`,
  `panic!`) outside tests. **Behaviour change**, for code that breaks a trait's contract only: a `FileProvider` or a
  `Read` that reports more octets than the buffer it was given holds is an `InvalidData` error (it panicked).
- `conn` module: a sans-I/O server connection for any method (`Connection`, `ConnConfig`, `ConnLimits`, `Event`,
  `RequestHead`, `Response`). Request content is streamed with back-pressure and bounded; a request cut short is
  reported as failed, never as complete; the program writes its own response (known length, chunked, or
  close-delimited to HTTP/1.0); `Expect: 100-continue` is answered when the content is asked for. The program says
  whether the transport is `Plain` or `Secure` and may attach a peer value. `CONNECT` is refused. `OPTIONS *` is
  delivered to the program with the path `*` (RFC 9112 3.2.4); `*` with any other method is `400`. So is
  `OPTIONS http://host` (empty path, no query: RFC 9112 3.2.4 paragraph 5, RFC 9110 4.2.3 paragraph 4); other
  methods get `/` for an empty path, as before.
- **Behaviour change:** a request with `Content-Type` lines of differing values is `400` and the connection closes
  (RFC 9110 8.3); 0.1.0 served it. Identical repeats are still accepted.
- `Request::combined_header`: the lines of a list field joined with `, ` in order (RFC 9110 5.2).
- **Behaviour change:** `OPTIONS *` and `OPTIONS /path` are answered `200` with `Allow` and no content (was `405`);
  `Allow` on a `405` now reads `GET, HEAD, OPTIONS`. `parse_head` is unchanged.
- Content of unknown length: `FileInfo::unknown_length()`; chunked to HTTP/1.1, close-delimited to HTTP/1.0, `Range`
  ignored.
- Fix (unreleased code only): under `BodyPolicy::Drain`, a directory request with `Expect: 100-continue` was answered
  `404` keep-alive and its content parsed as the next request.
- `client` module: a sans-I/O HTTP/1.1 client connection (`ClientConnection`, `ClientLimits`, `RequestSpec`,
  `Response`, `ClientError`) and `exchange` over a blocking `Read + Write` stream. One request at a time, strict
  response parsing with the framing of RFC 9112 6.3, bounded sizes. Obsolete line folding in a response is replaced by
  SP (RFC 9112 5.2) and ends the connection's reuse; the server still refuses it in a request.
  Before release, after a consumer's trial: `abort` and `response_started` (nothing is completed after a reset);
  `feed` and `finish` never fail while a complete response waits to be taken (`failure` shows the error);
  `exchange_with` (a callback that can cancel, for deadlines); `RequestSpec::validate`; targets held to origin-form
  exactly; every transfer coding but `chunked` refused; `ClientLimits` carries the chunked framing bounds itself, with
  one body limit; `Response::version`; `pending_transmit` and `advance_transmit`; a status line with no SP after the
  code is accepted; `exchange` reads an early answer after a failed write.
- Request bodies, opt-in: `Session::set_body_policy(BodyPolicy::Drain(..))` frames `Content-Length` and chunked content,
  discards it, keeps the connection, answers `Expect`. The default is unchanged.
- Conditional requests: `FileProvider::file_info` (defaulted) may supply `ETag` and modification time; `304` and `412`,
  `ETag` and `Last-Modified` on `200` and `206`. **Behaviour change:** preconditions are now evaluated even without
  validators, so `If-Match: "x"` is `412` and `If-None-Match: *` is `304` (0.1.0 ignored them, against RFC 9110 13.2.1).
  A `206` answering `If-Range` omits `Content-Type` and `Last-Modified`.
- `httpkit serve` sends weak validators from each file's size and modification time.
- Fix: a `Transfer-Encoding` whose final coding is not a single `chunked` is `400`, not `501` (RFC 9112 6.3 item 4).
- Fix: a request line of exactly the limit could be `414` when a read ended between CR and LF; an over-long line
  followed by a bare LF was `400` or `414` depending on the cut.
- `MemoryFiles` uses a `BTreeMap` (no randomly seeded hasher).
- `cond` module; `docs/limits.md`.
- Time limits and staged close as data: `Timeouts`, `Deadline`, `DeadlineKind`, `CloseStage`, `CloseReason`, and
  `Session::{set_timeouts, on_time, next_deadline, close_stage, close_reason, peer_closed, set_body_window}`. Nothing
  changes for a caller that does not call them.
- **Behaviour change:** a connection whose first octet is 22 (a TLS handshake record) is closed without a response
  (0.1.0 answered `400` once it saw a line end).
- `httpkit serve` takes its timeouts from the library: a head timeout now answers `408` before closing, a client that closes
  its side in the middle of a request is answered `400`, and every close after a response is staged.

- `sandbox`: `PathProfile` (`Portable` default, `Posix`, `Windows`), `Alias`, `sanitize_path_with`; `sanitize_path` accepts
  what it did.
- **Behaviour changes:** a directory request (`/dir/`) is `404`, not `400`; `HTTP/1.2` to `HTTP/1.9` are served as `1.1`,
  not `505` (RFC 9110 6.2 paragraph 8); a `Transfer-Encoding` member that is not a `transfer-coding` is `400`;
  `encode_head` refuses `Content-Length` with `Transfer-Encoding`; a reversed `Range` with both numbers past 64 bits is
  ignored, not `416`.
- Fix: a header the writer refused (content type or entity tag) got a `500` head followed by the file.

## 0.1.0 (2026-12-05)

First usable version: the sans-I/O HTTP/1.1 server core extracted from `pxekit-http` and hardened.

- Strict request-head parser: request line, origin-form and absolute-form targets, `Host`, field lines; bare LF and bare
  CR, obsolete line folding, whitespace before the colon, repeated or conflicting `Content-Length`, any
  `Transfer-Encoding`, control and non-ASCII octets are refused; every refusal closes the connection.
- `Session`: one connection as a state machine (`feed`, `poll_transmit`, `has_output`, `should_close`); `GET` and `HEAD`
  with `Content-Length`, a single byte range (`206`, `416`), persistent connections (HTTP/1.1 and HTTP/1.0 keep-alive),
  responses in order, bounded input buffering.
- Path sandbox (`sanitize_path`) and a `FileProvider` trait; an in-memory provider for tests.
- A content-type hook (`Config::content_types`, default `application/octet-stream`).
- `Session::set_time` (the core has no clock; with a time it sends `Date` on every response). `date`: HTTP-date formatter
  and strict parser. `chunked`: a resumable chunked request-body decoder with limits (not yet used by `Session`).
  `chunked_out`: a chunked response encoder (not yet used by `Session`).
- A request line over the limit is `501` when the method alone is too long and `414` otherwise (was always `414`).
- `httpkit-cli`, a separate crate with the `httpkit` binary: `serve DIR` (a read-only static file server with timeouts, a
  connection cap and containment checks) and `check FILE` (what would httpkit answer to this raw request).
- 205 tests including hostile-input, fragmentation and seeded fuzz suites; a mutation re-run (77 of 83 mutants killed, the
  6 survivors equivalent) and further per-module sweeps back 56 `ROADMAP.md` rows (`docs/evidence*.md`).

Not done (see `ROADMAP.md`): request bodies (the decoder exists but `Session` still refuses bodies), deadlines as data, conditional requests,
multiple ranges, TLS (a sibling's job). Request bodies are refused, not read.
