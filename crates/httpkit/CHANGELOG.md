# Changelog

## Unreleased (0.1.0, not published)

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

Known conformance gap: received preconditions (`If-None-Match` and the others) are ignored; RFC 9110 13.2.1 says an origin server
MUST evaluate them, so this is planned for 0.2 (`ROADMAP.md`, D6).

Not done (see `ROADMAP.md`): request bodies (the decoder exists but `Session` still refuses bodies), deadlines as data, conditional requests,
multiple ranges, TLS (a sibling's job). Request bodies are refused, not read.
