# Evidence for the connection rows

Written 2026-12-13. `ROADMAP.md` was not edited; the verdicts are a recommendation for whoever flips the rows. This file
supersedes what `evidence-hostile.md` and `evidence-bodies.md` say about `hdr.buffer` and `conn.expect`.

Read through the `rfc_*` tools on 2026-12-13: RFC 9112 sections 2.2, 6.3, 8, 9.3, 9.5, 9.6, 9.7, 9.8, C.2.2 (and its
errata); RFC 9110 sections 7.8, 10.1.1, 15.5.9, 15.5.18, 17.5; RFC 9931 sections 3, 4, 6, 7, 8 (no errata); RFC 9846
section 5.1.

## Verdicts

Test names are in `crates/httpkit/tests/`. A name ending in `*` stands for every test with that prefix.

| Row | Verdict | Tests | Mutants |
|---|---|---|---|
| `conn.tls.refused` | claimable | `conn_tls.rs::conn_tls_refused_*` | T1-T5 |
| `conn.close` | claimable | `conn_close.rs::conn_close_*` (not `conn_close_staged_*`) | C1-C8 |
| `conn.close-staged` | claimable; the field is `Timeouts::drain_bytes`, not `Limits::drain_bytes` | `conn_close.rs::conn_close_staged_*` | S1-S6 |
| `conn.timeouts` | claimable | `conn_time.rs::conn_timeouts_*` | D1-D11, D13, D14 |
| `conn.slow` | claimable; the thresholds are `Timeouts` fields, not `Limits` fields | `conn_time.rs::conn_slow_*` | W1-W8 |
| `hdr.slow` | claimable; the field is `Timeouts::head`, not `Limits::head_deadline` | `conn_time.rs::hdr_slow_*` | H1, H2 |
| `conn.error-close` | claimable | `conn_error.rs::conn_error_close_*` | E1, E3-E7 |
| `conn.http10` | claimable | `conn_proto.rs::conn_http10_*` | P1-P4 |
| `conn.upgrade` | claimable | `conn_proto.rs::conn_upgrade_*` | U1-U4 |
| `conn.expect` | **not claimable as worded** | `conn_proto.rs::conn_expect_*`, `bodies.rs::conn_expect_values` | X1-X3 |
| `hdr.buffer` | claimable | `conn_buffer.rs::hdr_buffer_*`, `hostile_shared_buffer.rs::hdr_buffer_*` | B1-B5 |

## Notes on the rows

* **`Limits` could not grow.** It is a public struct without `#[non_exhaustive]` in the published 0.1.0, so a new field
  would break callers. The time limits and the drain bound are in `Timeouts`, set with `Session::set_timeouts`.
* **`conn.tls.refused` changes behaviour.** 0.1.0 answered a ClientHello `400` once it saw a line end, and one case in
  `hostile_smuggling.rs` expected that; the case moved to `conn_tls.rs`. The silent close the row asks for also departs
  from the SHOULD of RFC 9112 section 2.2 paragraph 9 (answer `400`), which a TLS client could not read anyway.
* **`conn.timeouts`.** "A client that has an outstanding request in transit may repeat it" is a permission for clients
  (RFC 9110 section 15.5.9 paragraph 2); the server's part is the `408` and the close.
* **`conn.expect`.** "Any other expectation is `417`" holds under `BodyPolicy::Drain` only. Under the default policy
  `Expect` is not looked at. RFC 9110 section 10.1.1 paragraph 5 makes `417` a MAY, so the default was left alone. The
  row is claimable if it says "under `BodyPolicy::Drain`", or if the owner wants `417` by default and accepts the change.
* **`conn.upgrade`.** RFC 9931 adds requirements for `CONNECT` only (section 8), and only for proxies. This server
  refuses `CONNECT` and closes. Bytes sent optimistically after a refused upgrade are read as HTTP/1.1.
* **`hdr.buffer`.** Body bytes that arrive in the same read as the head are held up to the head bound, `max_head + 1`,
  even under a smaller body window; while `100 Continue` waits to be taken they stay there.
* **Limits of the time rules.** They act only when the caller calls `Session::on_time`, and count from the first call
  that sees the wait, so a deadline is never early. There is no minimum rate for writing: a peer that takes a little
  within each `write_stall` keeps the connection for as long as the file lasts.

## Mutation runs

Each mutant was applied alone to a copy of the workspace outside the repository, and the `conn_*` suites run. Every
mutant listed failed at least one test.

| Ids | What was broken |
|---|---|
| T1, T2 | the TLS octet |
| T3, T4, T5 | first-octet-only; the reported reason; the close without a drain |
| C1, C2 | the `HalfClose` and `Flush` stages |
| C3-C6 | what `peer_closed` does with a pending response, an idle connection, a cut request |
| C7 | the final `Close` after an abort |
| C8 | a closing response no longer stops further requests |
| S1-S3 | the drain's byte bound: inclusive, enforced, counted from the half-close |
| S4-S6 | the drain's deadline and the default byte bound |
| D1-D5 | what each expiry does, and when it is due |
| D6-D10 | progress and phase changes restarting the count; which limit applies |
| D11, D13, D14 | `HEAD`; the `408`; the count starting once |
| W1-W8 | the rate rule: off switch, grace, bytes, head and content counted apart, nearest deadline wins |
| H1, H2 | the head deadline, and that more bytes do not move it |
| E1, E3-E7 | each error path's choice to close or keep |
| P1-P4 | HTTP/1.0 persistence and its confirmation |
| U1-U4 | honouring `Upgrade`, answering `101`, `CONNECT` |
| X1-X3 | `Expect` on HTTP/1.0, unknown members, case |
| B1-B5 | the body window, its floor and extent, the head cap, the consumed count |

One further mutant, D12, survived: it removed a check in `next_deadline` that could never fail, since every change of what
is awaited already clears the start time. The check was removed.
