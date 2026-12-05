# Migration: what `pxekit-http` becomes

Written 2026-12-05 against `D:\code\pxekit`, branch `http`, commit `0eede5c`, read through the worktree
`D:\temp\claude\pxe-http` (read only). That crate is still in development; **re-read it before acting on any line below**,
because the module list and the numbers are as of that commit. Nothing here edits `pxekit` or `pxekit-http`.

## The end state

`pxekit-http` is a thin layer for UEFI HTTP Boot over `httpkit`. It keeps only what is about booting:

- `bootfile`: `boot_url`, `dhcpv4_option67` (the one-octet option length) and `dhcpv6_option59` (the 16-bit length), which
  compose the URL a DHCP option carries and refuse a path the sandbox would refuse.
- the `Uefi` content-type policy (`application/efi` and the others, still unverified against firmware).
- `Config::uefi_boot()`: the lab preset, with the limits, methods, range policy and refusals below.
- the glue to `pxeserve`'s file provider and sandbox (`srv.sandbox`, which resolves symbolic links and junctions on disk and
  stays in `pxeserve`).
- the UEFI-specific rows: `httpboot.*`, the `https` boot-URI refusal, `hv.gen2.http`.

Everything that is general HTTP moves to `httpkit`.

## Module mapping

| `pxekit-http` module (branch `http`) | Lines | Becomes |
|---|---|---|
| `request.rs` (head parser, `Limits`, `Method`, `Version`, `Authority`, `ParseError`) | 522 | `httpkit::message` (`msg.*`, `smug.*`, `hdr.*`) |
| `response.rs` (`Status`, `encode_head`) | 117 | `httpkit::response` (`resp.*`) |
| `range.rs` (`evaluate_range`, `RangeOutcome`) | 100 | `httpkit::range` (`res.range.*`) |
| `sandbox.rs` (`sanitize_path`, `SafePath`, `PathError`) | 240 | `httpkit::target` (`target.*`), profile `Portable` |
| `session.rs` (`Session`, `Config`) | 349 | `httpkit::conn` plus `httpkit::files` (`conn.*`, `res.*`) |
| `provider.rs` (`FileProvider`, `MemoryFiles`) | 67 | `httpkit::files` (`res.provider`) |
| `content_type.rs` (`ContentTypePolicy::Uefi`) | 39 | stays in `pxekit-http` |
| `bootfile.rs` | 150 | stays in `pxekit-http` |

The tests move the same way: `parser`, `smuggling`, `fuzz`, `range`, `sandbox`, `session` and `response` become httpkit
vectors (`mig.differential`), `boot_url` stays.

## What httpkit adds that `pxekit-http` does not have

Request bodies as streamed events, chunked responses, a `Date` header from a caller-supplied time, `Expect: 100-continue`,
staged connection close, deadlines as data, the `431`/`414` decision table as a `Limits` structure, a TLS-on-plain-port
refusal, and (optional) conditional requests. None is needed by UEFI HTTP Boot, so the UEFI preset leaves each off.

## Behaviours to settle before the swap

These are places where `pxekit-http`'s README and the httpkit rows could disagree. Each is resolved in the differential step
by the RFC sentence, not by whichever implementation was written first.

| Behaviour | `pxekit-http` (README, branch) | httpkit row | Decision |
|---|---|---|---|
| Oversize header status | `414` for the request line, `431` for the rest | `hdr.reqline`, `hdr.status` | D2; `pxekit`'s own `http.status` row says `400`, so pxekit's row changes with the migration |
| Bare LF and bare CR | refused | `msg.crlf` | D3, same default |
| Positive `Content-Length` on a request | `400` and close | `body.refused` | the UEFI preset keeps `400` and close |
| `Transfer-Encoding` of any kind | `501` (and `400` with `Content-Length`, or on HTTP/1.0) | `body.te.*` | httpkit decodes chunked; the preset still refuses it, so the status stays `501` for the preset only; the default answers per `body.te-cl` and `body.te.reject` |
| Multiple ranges | ignored, whole file `200` | `res.range.multi` | D5, same default |
| `If-Range` | any `If-Range` makes `Range` ignored | `res.range.ignored`, `res.cond` | D6; same until validators exist |
| `Host` strictness | stricter than RFC 3986 (no zone id, no `IPvFuture`, no percent-encoding) | `msg.host` | httpkit exposes the strict form as the default |
| Date | never sent | `resp.date` | the UEFI preset passes no time, so none is sent; a caller with a clock gets one (the RFC requires it of a server with a clock) |
| Backslash, `:` and device names in the path | refused | `target.sandbox` profile `Portable` | same |
| Filenames containing a literal `%` | cannot be served | `target.decode` | same, documented |

## Order of work (M7)

The whole of M7 is **after** the pxekit stack passes end to end. Concretely, the gate (`mig.gate`) is: in `pxekit`, the rows
`srv.transport` and `srv.simclient` are `[ok]` with `pxekit-http` as the HTTP implementation (a simulated UEFI HTTP Boot
client completing a full exchange in the normal test run); and in httpkit the rows `msg.*`, `body.*`, `smug.*`, `hdr.*`,
`resp.*`, `conn.*`, `target.*`, `res.*` and `hostile.*` are `[ok]`. `hv.gen2.http` is run once against a real Generation 2
guest if a Hyper-V host exists (owner decision D7 in pxekit); its absence does not block the migration, since the end-to-end
simulated client is the gate.

1. **Freeze the baseline.** Tag `pxekit` branch `http` (`mig.rollback`) and record the commit.
2. **Differential, in httpkit** (`mig.differential`). Copy `pxekit-http`'s test vectors into `tests/corpus/` as data, each
   file naming its origin commit. Run them against httpkit through the UEFI preset. Every case where status, close behaviour
   or output bytes differ gets a line in this file with the deciding RFC sentence. No code is copied across, only vectors.
3. **Preset** (`mig.preset`). `Config::uefi_boot()` lives in `pxekit-http` (it is about UEFI) or in httpkit (D1); either way
   its defaults are listed in a test that reads like the README table.
4. **Facade** (`mig.facade`). In `pxekit`, `pxekit-http` gains the dependency on httpkit (mechanism: owner decision D9) and
   re-exports the httpkit types under the existing names, with `bootfile` and `content_type` unchanged. The public names do
   not change in this commit; `pxeserve` still compiles untouched. The commit message states why the dependency is added
   (`AGENTS.md`: "Do not add a dependency without saying why in the commit message").
5. **Dedupe** (`mig.dedupe`). Delete `request`, `response`, `range`, `sandbox`, `session` and `provider` from `pxekit-http` in
   a commit of their own; name each moved test in the message. `cargo fmt --check`, `cargo clippy --all-targets -- -D
   warnings`, `cargo test` and `cargo doc --no-deps` must pass in both repositories before and after.
6. **Rows** (`mig.rows`). In `pxekit`'s `ROADMAP.md`, the `http.*` rows become pointer rows. Proposed mapping, each to be
   re-checked at migration time:

| `pxekit` row | Closed by |
|---|---|
| `http.request-line` | `msg.reqline`, `msg.method`, `msg.version`, `msg.target.forms` |
| `http.fields` | `msg.fields.*`, `smug.lf-only`, `smug.obs-fold`, `smug.ws-colon` |
| `http.get-head` | `res.get-head`, `res.methods`, `resp.allow` |
| `http.length` | `body.*`, `smug.cl-*`, `resp.length` |
| `http.range` | `res.range.*` |
| `http.keepalive` | `conn.keepalive`, `conn.order`, `conn.close` |
| `http.status` | `resp.errors`, `hdr.status` |
| `http.target.map` | `target.*` |
| `http.tls.refused` | `conn.tls.refused`, plus the `https` boot-URI refusal in `httpboot.uri` (stays in pxekit) |

7. **Rollback** (`mig.rollback`). If the differential or the end-to-end run regresses, `pxekit-http` is pinned back to the tag
   from step 1; the facade commit is reverted, not patched. The tag name and the one command are written here at step 1.

## Risks

- **Two sources of truth during development.** `pxekit-http` keeps growing on its branch while httpkit is built. The plan
  tolerates this because only vectors cross, but the vector set must be re-copied at step 2, not at planning time.
- **Preset drift.** If the UEFI preset is not tested row by row, httpkit's stricter or looser defaults will silently change
  what firmware sees. Mitigation: `mig.preset` and the end-to-end simulated client.
- **Firmware behaviour is unverified in both places.** The README of `pxekit-http` lists eight unverified firmware
  behaviours (content type, `Range`, absolute-form, keep-alive reuse). Migration does not close them; `hv.gen2.http` does.
- **Dependency mechanism.** Neither repository has a remote (D9). A path dependency makes `pxekit`'s CI need a sibling
  checkout; decide before step 4.
