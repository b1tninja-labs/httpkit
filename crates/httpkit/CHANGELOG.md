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
- 94 tests including hostile-input, fragmentation and seeded fuzz suites; a mutation re-run (77 of 83 mutants killed, the
  6 survivors equivalent) backs 36 `ROADMAP.md` rows (`docs/evidence.md`).

Not done (see `ROADMAP.md`): request bodies and chunked decoding, `Date`, deadlines as data, conditional requests,
multiple ranges, TLS (a sibling's job). Request bodies are refused, not read.
