# httpkit plan

Written 2026-12-05. `httpkit` is a first-party, sans-I/O HTTP/1.1 **server** core in Rust: it turns the bytes a connection
received into request heads, request bodies and decisions, and turns responses into the bytes to send, without a socket, a
file, a clock or a random source. It is the general version of `pxekit-http` (`D:\code\pxekit`, branch `http`), which is
scoped to what UEFI HTTP Boot needs; `pxekit-http` becomes a thin UEFI layer over this crate once the pxekit stack passes
end to end (`docs/migration.md`). `ROADMAP.md` holds the rows, `docs/sources.md` the sources, `docs/rfc-map.md` the RFC
spine and its status, `docs/plan.md` the portfolio position, `docs/migration.md` the pxekit hand-over.

## Scope

The specification is RFC 9110 (semantics), RFC 9112 (HTTP/1.1) and, for targets, RFC 3986, all current
(`docs/rfc-map.md`; RFC 7230 to 7235 and 2616 are obsolete and are never cited).

- **Message framing** (RFC 9112 2, 6, 7.1): a message is a byte sequence parsed as octets, a start line, field lines, an
  empty line and a body whose length is decided by the rules of 6.3 and nothing else. Request bodies are framed by
  `Content-Length` or the chunked coding and delivered to the caller as events; responses are written with a known length,
  chunked, or (for HTTP/1.0 clients) close-delimited.
- **Request head parsing** (RFC 9112 3, 5): the request line, the four target forms (the origin server accepts
  absolute-form), `Host`, field lines, with strict handling of every place where lenient parsing is a smuggling risk
  (`smug.*`) and bounded sizes everywhere (`hdr.*`).
- **Responses** (RFC 9110 15, RFC 9112 4): status line and field section built through one writer that refuses bytes that
  could split a response; the bodiless statuses and HEAD obey 6.3; `Date` only when the caller supplies a time; a fixed set
  of error responses that do not echo input.
- **Byte ranges** (RFC 9110 14): single range, `206`, `416`, `Accept-Ranges`, with a stated policy for several ranges and
  for the denial-of-service cases of 17.15.
- **Persistent connections** (RFC 9112 9): keep-alive, `Connection: close`, ordered responses, staged close, idle and
  head-completion deadlines expressed as data the caller acts on.
- **Target mapping** (RFC 3986 2.1, 5.2.4, 7.2; RFC 9110 17.3): the request path is decoded once, split on the raw `/`,
  checked against a path sandbox profile and handed to the caller as validated segments; the crate never joins a path onto a
  directory.
- **A static-resource layer** over those (the `pxekit-http` `Session` shape): GET and HEAD of resources a caller-supplied
  provider describes, with a content type and, later, validators.
- **Hostile input as a first-class requirement.** Request-smuggling rows (`smug.*`), header-size and resource-exhaustion
  rows (`hdr.*`) and shared rows (`hostile.*`) carry the same weight as the happy path.

## Boundaries

- **Sans-I/O.** Bytes in, bytes and decisions out. No sockets, files, clocks, randomness, threads or async runtime
  (`hostile.noio`). Time enters as a value the caller passes (`Date`, deadlines); the file system enters through a provider
  trait.
- **First-party and dependency-free.** `std` only, no `unsafe` (the lint table in `Cargo.toml` forbids it). This follows the
  workspace rule for Rust projects (`docs/sources.md`).
- **The caller owns the socket, the clock and the policy that needs them.** Timeouts are reported as "a deadline is
  this far away" and answered with "the deadline passed" (`conn.timeouts`); the core never sleeps.
- **TLS is a seam, not a feature.** `tlskit` (`D:\code\tlskit`) is a sibling first-party sans-I/O TLS library with the same
  feed-octets, take-octets shape. The composition belongs to the program that owns the socket: plaintext from the TLS
  engine is `feed`-ed to an httpkit connection and httpkit's output is written back through the TLS engine, which is how
  RFC 9112 9.7 describes HTTP over TLS. httpkit does not depend on `tlskit`, and a plaintext connection that receives a TLS
  ClientHello refuses it cleanly (`conn.tls.refused`). The connection records whether its transport was secure as data
  (`conn.tls.seam`), because the `https` scheme and `Secure` decisions are the caller's.
- **Origin server only.** It answers requests addressed to it. It is not a proxy or gateway.
- **Policy is a value, not a fork.** Limits, strictness and the multiple-range policy are fields of one `Config`, with a
  strict default. `pxekit` selects a preset; it does not patch the parser.

## What is deliberately not built

- **No general-purpose client.** Changed on 2026-12-13 at the owner's request: this bullet used to read "No client side".
  `client` is now a sans-I/O HTTP/1.1 client connection, one request at a time over a transport the caller supplies, built
  first for DNS over HTTPS (RFC 8484). The connection follows no redirect itself; `redirect` (with `uri`) is a separate
  sans-I/O decision step over it, the caller performing each exchange. Still not built: a connection pool, pipelining,
  proxy requests, `CONNECT`, upgrades, retries, cookies and authentication. The test reader of owner decision D12 stays unexported.
- **No HTTP/2 and no HTTP/3.** RFC 9113 and RFC 9114 are current documents that this crate does not implement. They need
  HPACK or QPACK, stream multiplexing and, for HTTP/3, QUIC; none of that belongs in an HTTP/1.1 framing core. A caller that
  wants them builds a sibling.
- **No TLS and no ALPN.** See the seam above. Certificate trust is the `tlskit`, `certpath` and `x509kit` family's.
- **No `Upgrade`.** `Upgrade` is ignored, never honoured; no WebSocket, no `h2c`. RFC 9931 updates RFC 9112 for
  optimistic protocol transitions: it is read before any upgrade is built (`conn.upgrade`).
- **No proxying or tunnelling.** No `CONNECT`, `TRACE`, `Via`, `Forwarded`, or absolute-form forwarding. `OPTIONS *` is
  answered or refused by a stated row, not forwarded.
- **No caching.** RFC 9111 is not implemented (this is an origin server). The writer can emit a `Cache-Control` value the
  caller supplies.
- **No compression, content negotiation, cookies or authentication schemes.** `Content-Encoding`, `Accept-*`, `Set-Cookie`,
  `WWW-Authenticate` and `Authorization` are fields the caller can read and write as opaque values; the core assigns them no
  meaning. A transfer coding other than `chunked` is `501` (RFC 9112 6.1).
- **No multipart responses in v1.** No `multipart/byteranges` body (decision D5).
- **No application framework.** No router, no handlers registry, no templates, no sessions. A caller that wants dynamic
  responses reads request events and writes a response; that is the whole API.
- **No file serving by itself.** The provider trait describes a file by length and a read-at-offset; opening, directory
  listings, symbolic-link containment and Windows file-name semantics beyond the string sandbox are the caller's
  (`pxeserve`'s `srv.sandbox` in the pxekit case).
- **No UEFI HTTP Boot specifics.** The `HTTPClient` class identifier, boot-URL composition for DHCP options 67 and 59, the
  `application/efi` content-type policy and the lab defaults stay in `pxekit-http`.

## Layering

One crate with modules, until owner decision D1 says otherwise. The layout follows `docs/layout.md` of the scaffold
(`lib.rs` is declarations and re-exports).

| Module | Holds | Depends on |
|---|---|---|
| `limits`, `config` | `Limits`, `Strictness`, `Config` presets | nothing |
| `message` | octet parser for the head: request line, target forms, `Host`, field lines | `limits` |
| `body` | body-length decision, `Content-Length`, chunked decoder, body events | `message` |
| `response` | status, field writer, head encoder, chunked encoder, fixed error responses | nothing |
| `range` | byte-range parsing and evaluation | nothing |
| `target` | percent-decoding, dot segments, path sandbox, `SafePath` | nothing |
| `conn` | the per-connection state machine: events in, bytes and decisions out | the above |
| `files` | the static-resource layer: provider trait, GET and HEAD, range answers | `conn`, `range`, `target` |

`conn` is the engine; `files` is the first (and only built-in) handler over it. Nothing in `conn` knows what a file is.

**Layout as extracted (2026-12-05).** The first code is the hardened `pxekit-http` core, which has not yet been split along
the table above. Its modules are `request` (the head parser, `Limits`, `Method`, `Version`, `Authority`), `response`,
`range`, `sandbox` (the `target` row), `provider` and `session` (`conn` and `files` together: the engine and the static
layer are one type, `Session`). They keep their names so the downstream switchover is an import change, not a rename; the
table is the destination, reached when request bodies, chunked output and deadlines are built and `Session` is split.

## Hostile input

The server is reachable by anything that can open a connection. Every parser takes bytes from the peer and must return an
error or a shorter reading, never panic, never size an allocation or a loop from an unchecked field, and never answer with
more than a bounded multiple of the request (`hostile.*`). A framing ambiguity is resolved by refusing the message and
closing the connection, not by repairing it (`smug.*`): RFC 9112 11.2 says the framing rules of 6.3 were introduced to reduce
request smuggling, and the rows follow them to the letter. Size limits are enforced as errors, never as silent truncation:
RFC 9110 5.4 says a server that receives a field larger than it wishes to process MUST respond with a 4xx, because ignoring
it increases vulnerability to smuggling (`hdr.*`).

## Name

`httpkit` is not yet checked for crates.io (the scaffold says so); `publish = false` stays. It is not registered in
`D:\code\PORTFOLIO.md`; see `docs/plan.md`.

## Ladder

M0 sources, the rows, the corpus. M1 request head: octets, line discipline, request line, target forms, `Host`, fields, and
the head-size limits. M2 body framing: `Content-Length`, chunked, the conflict rules, and the smuggling corpus over M1 and
M2. M3 responses: writer, length rules, bodiless statuses, chunked output, error set. M4 connections: keep-alive, close,
deadlines, TLS refusal, and the `conn` engine. M5 targets and the static layer: path mapping, sandbox, GET and HEAD,
range, content type. M6 hardening: fuzz, differential, amplification, the optional rows (conditionals, `Expect`). M7
migration: `pxekit-http` becomes a layer (after the pxekit stack passes end to end; `docs/migration.md`). The order inside a
milestone follows the sources the rows depend on; rows marked with a dagger wait for a section to be read.
