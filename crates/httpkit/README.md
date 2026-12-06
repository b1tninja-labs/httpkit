# httpkit

A sans-I/O HTTP/1.1 **server** core in Rust. Std only, no dependencies, no `unsafe`. It parses request heads,
decides the response and produces the bytes; it owns no socket, no clock and no file system. Files come from a
`FileProvider`; the caller moves bytes. Extracted from `pxekit-http` (UEFI HTTP Boot); the UEFI-specific parts
(boot-URL composition for DHCP options 67 and 59, the UEFI content-type labels) stay in pxekit.

Status: **a usable 0.1.0 core, not yet at the scope of `PLAN.md`.** What is built is listed under "What is built"
below, plus the unwired building blocks `chunked` (a request-body decoder), `chunked_out` (a response encoder) and `date`;
the rest of `ROADMAP.md` (request bodies in `Session`, deadlines as data, conditional requests) is open. The
`httpkit-cli` crate has the `httpkit serve` and `httpkit check` commands. `publish = false`; the crate name is not yet checked on crates.io.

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

The caller owns timeouts. A client that sends half a head and stops is waited for; the size limits bound memory, not
time.

## What is built

| Area | Behaviour |
| --- | --- |
| Methods | `GET`, `HEAD`. Known other methods (`POST PUT DELETE CONNECT OPTIONS TRACE PATCH`) get 405 with `Allow: GET, HEAD`; any other token gets 501; a non-token gets 400. |
| Versions | `HTTP/1.1` and `HTTP/1.0`. Another well-formed `HTTP/d.d` gets 505; malformed gets 400. The response always says `HTTP/1.1`. |
| Targets | origin-form and `http://` absolute-form. Absolute-form wins over `Host` (RFC 9112 3.2.2). `*`, authority-form, `https://`, userinfo, fragments, backslashes, raw non-ASCII, bad `%XX` get 400. Empty path in absolute-form becomes `/`. |
| Host | HTTP/1.1 requires exactly one valid `Host` (400 otherwise, RFC 9112 3.2). Host is validated, never used for routing. Stricter than RFC 3986: non-empty, no percent-encoding, no IPv6 zone id, no `IPvFuture`, port `1*DIGIT` within 16 bits. |
| Limits | Defaults: request line 8192, field line 8192, 64 fields, 16 KiB head. 414 for a long request line or target (501 when the method alone is longer than the limit), 431 for the rest. RFC 9112 3 recommends supporting at least 8000 for the request line. Input buffering is capped at `max_head + 1`; `feed` returns a short count when full. |
| Line discipline | CRLF only. Bare LF or bare CR is refused (RFC 9112 2.2 allows refusal or repair; repair is where implementations disagree). One empty line before the request line is ignored (2.2); a second is refused. Exactly one SP between request-line parts. |
| Field lines | obs-fold and whitespace after the start line: 400 (5.2, 2.2). Whitespace before the colon: 400 (5.1). Non-token names: 400. Values: printable ASCII, SP, HTAB only; NUL, other controls, DEL and non-ASCII: 400. |
| Request bodies | None are read. `Content-Length` of 0 (also `0, 0`) is fine; any positive value: 400. Differing, signed, hex, empty or garbage values: 400 (6.3 item 5). `Transfer-Encoding` of any kind: 501 (6.1); with `Content-Length`, or on HTTP/1.0: 400 (6.1, 6.3 item 3). Every refusal closes the connection and nothing queued behind it is answered. |
| Persistence | 1.1 persistent unless `Connection: close`; 1.0 only with `Connection: keep-alive` (RFC 9112 9.3), answered with `Connection: keep-alive`. Errors always close. `Upgrade` is ignored, never honoured. Pipelined requests are answered in order, one at a time. |
| GET/HEAD | 200 with `Content-Length`, `Content-Type`, `Accept-Ranges: bytes`. HEAD sends the same head, no body; a refusal of a HEAD request (400, 405, 414, 431, 501, 505) is a head with no body too (RFC 9110 9.3.2). Never chunked: the length comes from the provider. 404 keeps a persistent connection open. Provider error before the head: 500 and close. Provider error or short file mid-body: `poll_transmit` returns `Err` and the session is dead (the length is already promised). |
| Range | Single range only: `a-b`, `a-`, `-n`, clamped per RFC 9110 14.1.2, answered 206 with `Content-Range: bytes a-b/len`. Well-formed but unsatisfiable: 416 with `Content-Range: bytes */len`. Multiple ranges, other unit, malformed spec, empty file, two `Range` lines, any `If-Range` (no validator is ever issued, so it cannot match), or a non-GET: the header is ignored and the whole file is sent with 200 (RFC 9110 14.2 permits ignoring). No `multipart/byteranges`. Numbers saturate rather than overflow. OWS after `=` is accepted (errata 7306). |
| Not built | 304/conditional requests (no `ETag` or `Last-Modified` exists to compare; RFC 9110 13.2.1 says an origin server MUST evaluate received preconditions, so this is a known conformance gap, planned for 0.2), `Date` unless the caller supplies a time with `Session::set_time` (a core without a clock must not send one, RFC 9110 6.6.1), `Server`, compression, TLS, multipart ranges, `OPTIONS`, request bodies, trailers. |
| Content-Type | `application/octet-stream` for everything by default. `Config::content_types` is a plain function `fn(&SafePath) -> &'static str`, so a caller supplies its own labelling (no extension table is built in). |
| Sandbox | `sanitize_path` is a pure function over the raw path: split on the raw `/` first, then decode each segment once. Refused: no leading `/`, `//`, trailing `/`, `.`/`..`/all-dot segments (also `%2e`), `%2f`, `%5c`, backslash, NUL (literal or `%00`), decoded `%` (double encoding), bad escapes, controls, non-ASCII, `:` (drive letters, NTFS streams), `<>"\|?*`, leading/trailing space, trailing dot, Windows device names with or without extension (`CON PRN AUX NUL COM0-9 LPT0-9 CONIN$ CONOUT$ CLOCK$`), over 2048 bytes, over 32 segments, segments over 255. Filenames containing a literal `%` cannot be served. A provider must still check containment of what it opens. |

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
