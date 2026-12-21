# httpkit

A sans-I/O HTTP/1.1 **server** core in Rust, with a small [client](#client). Std only, no dependencies, no `unsafe`. It parses request heads,
decides the response and produces the bytes; it owns no socket, no clock and no file system. Files come from a
`FileProvider`; the caller moves bytes. Extracted from `pxekit-http` (UEFI HTTP Boot); the UEFI-specific parts
(boot-URL composition for DHCP options 67 and 59, the UEFI content-type labels) stay in pxekit.

Status: **0.1.0 is on crates.io; this tree holds the unreleased 0.2.0 work** (`CHANGELOG.md`). Not yet at the scope of
`PLAN.md`: what is built is listed under "What is built" below; the rest of `ROADMAP.md` (body events, chunked
responses, deadlines as data) is open. The `httpkit-cli` crate has the `httpkit serve` and `httpkit check` commands.

**No TLS.** Everything here is plain `http://`. TLS belongs to a sibling (`tlskit`) composed by the program that owns
the socket; see `PLAN.md`.

## Use

```text
let mut session = Session::new(provider, Config::default());
let taken = session.feed(&bytes_from_socket);     // may be < bytes.len(): drain output, feed the rest
while session.has_output() {
    let n = session.poll_transmit(&mut buf)?;     // Err: provider failed mid-body, drop the connection
    socket.write_all(&buf[..n]);
}
if session.should_close() { socket.shutdown(); }
```

The core has no clock. To limit time, call `session.on_time(now)` after each `feed`, `poll_transmit` and
`peer_closed`, and again when `session.next_deadline()` passes; `session.close_stage()` says how to close
(half-close, drain, close). A session that is never told the time waits for ever for half a head; the size limits bound
memory, not time.

## What is built

| Area | Behaviour |
| --- | --- |
| Methods | `GET`, `HEAD`, `OPTIONS` (200 with `Allow`, no content). Known other methods (`POST PUT DELETE CONNECT TRACE PATCH`) get 405 with `Allow: GET, HEAD, OPTIONS`; any other token gets 501; a non-token gets 400. |
| Versions | `HTTP/1.1` and `HTTP/1.0`. A higher `HTTP/1.x` minor version is served as 1.1; another well-formed `HTTP/d.d` gets 505; malformed gets 400. The response always says `HTTP/1.1`. |
| Targets | origin-form and `http://` absolute-form. Absolute-form wins over `Host` (RFC 9112 3.2.2). `*`, authority-form, `https://`, userinfo, fragments, backslashes, raw non-ASCII, bad `%XX` get 400. Empty path in absolute-form becomes `/`. |
| Host | HTTP/1.1 requires exactly one valid `Host` (400 otherwise, RFC 9112 3.2). Host is validated, never used for routing. Stricter than RFC 3986: non-empty, no percent-encoding, no IPv6 zone id, no `IPvFuture`, port `1*DIGIT` within 16 bits. |
| Limits | Defaults: request line 8192, field line 8192, 64 fields, 16 KiB head. 414 for a long request line or target (501 when the method alone is longer than the limit), 431 for the rest. RFC 9112 3 recommends supporting at least 8000 for the request line. Input buffering is capped at `max_head + 1`; `feed` returns a short count when full. |
| Line discipline | CRLF only. Bare LF or bare CR is refused (RFC 9112 2.2 allows refusal or repair; repair is where implementations disagree). One empty line before the request line is ignored (2.2); a second is refused. Exactly one SP between request-line parts. |
| Field lines | obs-fold and whitespace after the start line: 400 (5.2, 2.2). Whitespace before the colon: 400 (5.1). Non-token names: 400. Values: printable ASCII, SP, HTAB only; NUL, other controls, DEL and non-ASCII: 400. |
| Repeated fields | List fields are read across lines (`Request::combined_header` joins them). A repeated `Host`, or `Content-Length` or `Content-Type` with differing values, is 400; a repeated `Range`, `If-Range`, `If-Modified-Since` or `If-Unmodified-Since` is ignored. |
| Request bodies | By default none are read: a `Content-Length` of 0 (also `0, 0`) is fine, any positive value is 400, any `Transfer-Encoding` ends the connection. `Session::set_body_policy(BodyPolicy::Drain(limits))` frames them instead (`Content-Length` or chunked, RFC 9112 6.3), discards them without buffering, answers the request and keeps the connection; over a limit is 413, `Expect: 100-continue` is answered, other expectations are 417. In both modes a `Transfer-Encoding` whose final coding is not a single `chunked` is 400, a coding before `chunked` is 501, and `Transfer-Encoding` with `Content-Length` or on HTTP/1.0 is 400. Body bytes are never parsed as a request. No body events reach the caller yet |
| Persistence | 1.1 persistent unless `Connection: close`; 1.0 only with `Connection: keep-alive` (RFC 9112 9.3), answered with `Connection: keep-alive`. A refused request always closes. `Upgrade` is ignored, never honoured. Pipelined requests are answered in order, one at a time. |
| GET/HEAD | 200 with `Content-Length`, `Content-Type`, `Accept-Ranges: bytes`. HEAD sends the same head, no body; a refusal of a HEAD request (400, 405, 414, 431, 501, 505) is a head with no body too (RFC 9110 9.3.2). Never chunked: the length comes from the provider. 404 keeps a persistent connection open. Provider error before the head: 500 and close. Provider error or short file mid-body: `poll_transmit` returns `Err` and the session is dead (the length is already promised). |
| Range | Single range only: `a-b`, `a-`, `-n`, clamped per RFC 9110 14.1.2, answered 206 with `Content-Range: bytes a-b/len`. Well-formed but unsatisfiable: 416 with `Content-Range: bytes */len`. Multiple ranges, other unit, malformed spec, empty file, two `Range` lines, a false `If-Range`, or a non-GET: the header is ignored and the whole file is sent with 200 (RFC 9110 14.2 permits ignoring). No `multipart/byteranges`. Numbers saturate rather than overflow. OWS after `=` is accepted (errata 7306). |
| Not built | In `Session`: request content handed to the caller and methods of its own (the `conn` module does both), `Server`, compression, TLS, multipart ranges, response trailers. `Date` is sent only when the caller supplies a time with `Session::set_time` (a core without a clock must not send it, RFC 9110 6.6.1) |
| Time and close | `set_timeouts(Timeouts)`, `on_time(now)`, `next_deadline()`: idle (close, no response), head and content (408), minimum byte rate over both (408), write stall (drop), drain after half-close (bytes and time). `close_stage()` and `peer_closed()` stage the close (RFC 9112 9.6); `close_reason()` says why the session ended it. A first octet of 22 (a TLS ClientHello) is closed unanswered. `set_body_window` bounds input held while content arrives |
| Conditional requests | `FileProvider::file_info` may give an `ETag` and a modification time; `If-Match`, `If-Unmodified-Since`, `If-None-Match`, `If-Modified-Since` and `If-Range` are then evaluated in the order of RFC 9110 13.2.2, giving 304 or 412, and 200 and 206 carry the validators. The default provider method gives none, and preconditions are still evaluated: `If-Match: "x"` is 412 and `If-None-Match: *` is 304 |
| Content-Type | `application/octet-stream` for everything by default. `Config::content_types` is a plain function `fn(&SafePath) -> &'static str`, so a caller supplies its own labelling (no extension table is built in). |
| Sandbox | `sanitize_path` is a pure function over the raw path: split on the raw `/` first, then decode each segment once. Refused: no leading `/`, `//`, trailing `/`, `.`/`..`/all-dot segments (also `%2e`), `%2f`, `%5c`, backslash, NUL (literal or `%00`), decoded `%` (double encoding), bad escapes, controls, non-ASCII, `:` (drive letters, NTFS streams), `<>"\|?*`, leading/trailing space, trailing dot, Windows device names with or without extension (`CON PRN AUX NUL COM0-9 LPT0-9 CONIN$ CONOUT$ CLOCK$`), over 2048 bytes, over 32 segments, segments over 255. Filenames containing a literal `%` cannot be served. A provider must still check containment of what it opens. |

## Client

`httpkit::client` is an HTTP/1.1 client connection with the same shape as the server: it moves no bytes itself. One
request is outstanding at a time. The first use is DNS over HTTPS (RFC 8484) over a TLS stream the caller supplies.

```text
let mut connection = ClientConnection::new(ClientLimits::default());
let response = client::exchange(&mut connection, &mut tls_stream, &RequestSpec {
    method: "POST",
    target: "/dns-query",
    host: "dns.example.net",
    headers: &[("Accept", "application/dns-message"), ("Content-Type", "application/dns-message")],
    body: &query,
})?;                                    // response.status, response.header("content-type"), response.body
if !connection.is_reusable() { /* close the stream */ }
```

Without a blocking stream, drive it by hand: `send_request`, `poll_transmit` until it returns 0 (or write from
`pending_transmit` and call `advance_transmit`, with no copy), `feed` what arrives, `poll_response`. Call `finish` only
for an orderly close; after a reset, an incomplete TLS close or a time-out call `abort`, which never completes a body,
and ask `response_started` whether any of a response had arrived.

**Deadlines.** A stream's time-outs bound one read, and a server that sends an octet at a time satisfies all of them.
`exchange` therefore has no deadline. `exchange_with` takes a callback, called before every write, flush and read, that
can cancel; with the sans-I/O calls the caller checks its clock between reads and calls `abort`. `Deadline` wraps any
`Read + Write` and fails with `TimedOut` once a closure of the caller's says time is up; it works with `exchange`,
`exchange_with` and `exchange_to`. None of these interrupts a blocked read, so set socket time-outs too.

**Large bodies.** `exchange_to(&mut connection, &mut stream, &request, &mut sink, max_body)` writes the content to a
`Write` as it is decoded, in bounded memory, under a cap that replaces `ClientLimits::max_body` for that call. The sink
has received content before the response is known to be complete, so discard it on any error. A large chunked body
also needs `max_chunk_overhead` raised.

| Area | Behaviour |
| --- | --- |
| Request | The client writes `Host`, and `Content-Length` when there is content or the method is `POST`, `PUT` or `PATCH`. Targets are exactly origin-form (RFC 9112 3.2.1: `pchar`, `/`, `?` and complete `%XX`), or `*` with `OPTIONS`. `RequestSpec::validate` runs the same checks without sending. Refused before anything is queued: a non-token method or field name, `CONNECT`, anything else in a target, whitespace or controls in the host, controls or non-ASCII in a value, and the caller fields `Host`, `Content-Length`, `Transfer-Encoding`, `TE`, `Upgrade` or a `Connection` other than `close`. |
| Framing | RFC 9112 6.3: none for `HEAD`, `1xx`, `204`, `304`; chunked; `Content-Length` (repeats must agree); otherwise to the close. `Transfer-Encoding` with `Content-Length` or on HTTP/1.0 is an error. A response cut short is an error, never a short body. `chunked` is the only transfer coding accepted: no `TE` is sent, so RFC 9112 7.4 allows no other. |
| Interim | `1xx` responses are dropped, at most 8 by default; `101` is an error. |
| Matching | Bytes that arrive when no response is due are an error: before the request head has been written out, or after the response. An error after a complete response is not returned until that response has been taken, so `feed(data)?` cannot lose it; `failure` shows it at once. |
| Strictness | CRLF only and no whitespace before the colon or before the first field line. One tolerance: a status line may end straight after the code, without the SP a server must send (RFC 9112 4). |
| Line folding | Each obs-fold in a response is replaced by one SP before the value is read, as RFC 9112 5.2 requires of a user agent, so framing is judged on the unfolded value. A response with a fold in any head ends the connection's reuse. Folded chunked trailers are refused. |
| Reuse | `is_reusable` is false after `close` from either side, HTTP/1.0 without `keep-alive`, a close-delimited body, a folded head, `finish` or `abort`, unsent content, or any error in a response. |
| Limits | `ClientLimits` (`docs/limits.md`): 16 KiB head, 64 fields, 65536 octets of content (`exchange_to` takes its own cap), 8 interim responses. |
| Not built | TLS, timeouts, pipelining, redirects by the connection itself (see Redirects), retries, a connection pool, proxy requests, trailers (read and dropped), content decoding. |

Over TLS, the stream must report an incomplete close as an error and not as end of file (RFC 9112 9.8), or a
close-delimited body could be cut short unnoticed.

`exchange` writes the whole request before it reads. If the write fails after the head has left it still reads what the
server said, so give a stream with a write time-out a read time-out too. It does not look for data already waiting on an
idle stream. A caller that must hear an early refusal while the server keeps the connection open, or distrusts the
server's framing across requests, drives the connection by hand (see the documentation of `exchange`).

## Redirects

`redirect::Redirect` holds a request and, given the status and fields of its response, says whether that is the final
response or rewrites the request for the next target. It opens nothing: the caller makes each exchange, directly or
through `redirect::follow`, with its own connections and TLS.

| Area | Behaviour |
| --- | --- |
| Followed | `301`, `302`, `303`, `307`, `308` with exactly one `Location`; anything else, `300` included, is returned as the final response. |
| Limits | The caller's hop limit; `Location` and the resolved URI at most 8000 octets unless set otherwise. |
| Target | Strict RFC 3986 reference, resolved against the current target; `http` or `https` only, no userinfo. The caller's predicate sees the absolute target, the method, whether there is content and whether the origin changes, and can refuse. `https` to `http` is refused unless the policy allows it. A fragment is inherited. |
| Method | `POST` becomes `GET` on `301`, `302` and `303`, and other methods but `HEAD` on `303`; `307` and `308` never change method or content. |
| Fields | Another origin: `Authorization`, `Cookie`, `Proxy-Authorization` and any the caller names are removed for good. Content dropped: `Content-*`, `Digest`, `Repr-Digest`, `Last-Modified`, `Expect` too. Connection fields go; `Host` is written from the target. |
| Not done | Cookies are not stored, nothing is retried, permanent redirects are not remembered, an `IPvFuture` host is refused. |

## Sources

RFC text was read through the `primarysource` tools; status and successors are in `docs/rfc-map.md` (RFC 9110, 9112
and 3986 are current; RFC 7230 to 7235 are obsolete), and every source in `docs/sources.md`.

## Develop

    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
    cargo doc --no-deps

`HTTPKIT_FUZZ_ITERATIONS` scales the seeded loops; failure messages carry the seed and iteration. Hostile-input suites
are `tests/hostile_*.rs`. The mutation evidence behind the `[ok]` rows is in `docs/evidence.md`. Minimum supported Rust
version: 1.85 (`docs/msrv.md`). Contributing: `CONTRIBUTING.md`.
