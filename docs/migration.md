# Migration: what `pxekit-http` becomes

## Status: the extraction is done in httpkit; the pxekit switchover is not

Done 2026-12-05 against `D:\code\pxekit` `main` (HEAD `085c63e`), crate `crates/pxekit-http`, read only. httpkit now holds
the generic HTTP/1.1 core and its tests; `pxekit` was **not** edited. The plan below ("The end state" onward) was written
earlier against the branch `http`; where it differs from this section, this section is current.

### The split that was made

| Stays in `pxekit-http` (UEFI HTTP Boot) | Moved to `httpkit` (generic HTTP/1.1) |
|---|---|
| `src/bootfile.rs` (`BootHost`, `BootUrlError`, `boot_url`, `dhcpv4_option67`, `dhcpv6_option59`) | `src/request.rs`, `response.rs`, `range.rs`, `sandbox.rs`, `session.rs`, `provider.rs` |
| `src/content_type.rs` (`ContentTypePolicy`, `content_type_for`, the `.efi`, `.iso`, `.img` labels) | the same modules' unit tests |
| `tests/boot_url.rs` | `tests/{parser,smuggling,session,range,response,sandbox,fuzz,hostile_limits,hostile_range,hostile_smuggling,hostile_split,hostile_sweep}.rs`, `tests/common/`, `tests/hostile_common/` (94 tests in httpkit, with its one added test) |
| the test `boot_url_name_length_limit_is_inclusive` (it was the last test in `hostile_sweep.rs`) | the content-type test, as `session.rs::content_type_hook` with a local function |

It split cleanly: the only code change in the moved modules is `Config::content_types`. It was a `ContentTypePolicy` (UEFI
labels); in httpkit it is a plain function `fn(&SafePath) -> &'static str` (`httpkit::ContentTypeFn`, default
`httpkit::octet_stream`), so `Config` stays `Copy` and `Default`. Nothing else in the moved code knows about UEFI.

### Behaviour differences from `pxekit-http` on `main` (read before the switchover)

The moved code is byte-identical to `pxekit-http` `main` (085c63e) apart from `Config::content_types`; httpkit has since gained:

1. **A request line over the limit whose first `limit+1` octets hold no SP and are all token characters is `501`, not `414`**
   (RFC 9112 section 3 paragraph 4: SHOULD 501 for a method longer than any implemented, MUST 414 for a too-long target).
   Any other over-limit line is still `414`. Two pxekit tests pinned 414 for an endless run of `a`
   (`hostile_limits.rs::a_big_feed_takes_only_the_cap_and_an_oversize_head_is_refused_once`,
   `session.rs::oversize_heads_get_414_and_431_and_unterminated_input_is_bounded`); they now expect 501 in httpkit. A pxekit
   test or doc that quotes "414 for a long request line" needs the same caveat.
2. **`Session::set_time(Option<u64>)`**: a program may supply Unix seconds; every response then carries `Date`. Not calling
   it keeps today's behaviour (no `Date`). `pxeserve` may call it with the system clock; nothing requires it.
3. New unwired modules `chunked`, `chunked_out`, `date`, and a CLI crate `httpkit-cli` (binary `httpkit`: `serve`, `check`).
4. **Unreleased 0.2.0** (not in 0.1.0): preconditions are evaluated (`If-Match: "x"` is 412, `If-None-Match: *` is 304,
   even with no validators), and a `Transfer-Encoding` whose final coding is not a single `chunked` is 400 where
   `pxekit-http` answers 501 (its "TE identity", "TE empty value", "TE twice" and `xchunked` cases).
5. Further unreleased changes a `Session` user will see: `/dir/` is 404 (was 400 and close); `HTTP/1.2` to `HTTP/1.9` are
   served as 1.1 (were 505); a first octet of 22 closes without a response (was 400); a `Transfer-Encoding` member that is
   not a `transfer-coding` is 400. All public API additions are additive: `Timeouts` and the `Session` timing methods,
   `PathProfile`, `sanitize_path_with`, `FileInfo`, `FileProvider::file_info` (defaulted), `set_body_policy`, `client`.

Since that commit, httpkit has 205 tests (not 94).

### What `pxekit` must change

1. **Dependency.** In `crates/pxekit-http/Cargo.toml` add `httpkit = { path = "../../../httpkit" }` (that is `D:\code\httpkit`
   from `D:\code\pxekit\crates\pxekit-http`; verified with a scratch consumer crate on `path = ".../httpkit/crates/httpkit"`).
   httpkit builds in its own workspace (edition 2024, MSRV 1.85, same lints); a path dependency on a crate that belongs to
   another workspace is fine. The commit message must say why the dependency is added (`AGENTS.md`), and CI must have `D:\code\httpkit`
   next to `pxekit` until there is a remote (owner decision D9).
2. **`crates/pxekit-http/src/lib.rs`.** Delete `pub mod provider, range, request, response, sandbox, session`. Keep `pub mod bootfile; pub mod content_type;`.
   Re-export the old names so `pxeserve` compiles unchanged:
   `pub use httpkit::{Authority, Config, ContentTypeFn, FileProvider, Host, Limits, MemoryFiles, Method, ParseError, PathError, RangeOutcome, Request, ResponseError, SafePath, Session, Status, Version, encode_head, evaluate_range, octet_stream, parse_head, sanitize_path};`
   Keep the existing `pub use bootfile::...` and `pub use content_type::...` lines.
3. **`bootfile.rs`.** `use crate::sandbox::{...}` becomes `use httpkit::{PathError, SafePath, sanitize_path}` (whatever it names
   from the old `sandbox` module). No behaviour change.
4. **`content_type.rs`.** `use crate::sandbox::SafePath` becomes `use httpkit::SafePath`. Keep `ContentTypePolicy` and add a function
   for the hook, for example `pub fn uefi_content_type(path: &SafePath) -> &'static str { content_type_for(path, ContentTypePolicy::Uefi) }`
   (or a `const fn` method returning a `ContentTypeFn` per policy). A caller that used
   `Config { content_types: ContentTypePolicy::Uefi, ..Config::default() }` writes `content_types: pxekit_http::uefi_content_type`.
   **`pxeserve` does not set `content_types` today** (grep: only `Config::default()` in `pxeserve/src/server.rs`), so it needs no change.
5. **`pxeserve`.** `use pxekit_http::{FileProvider as HttpProvider, SafePath}` (`server/files.rs`) and `use pxekit_http::Session`,
   `pxekit_http::Config` (`server/http.rs`, `server.rs`) keep working through the re-exports. If you would rather drop the facade, they
   become `httpkit::...`; that is a rename, not a behaviour change. Add `httpkit` to `pxeserve`'s `Cargo.toml` only in that case.
6. **Tests.** Delete from `crates/pxekit-http/tests/`: `parser.rs`, `smuggling.rs`, `session.rs`, `range.rs`, `response.rs`,
   `sandbox.rs`, `fuzz.rs`, `hostile_*.rs`, `common/`, `hostile_common/` (all moved). Keep `boot_url.rs` and
   re-add `boot_url_name_length_limit_is_inclusive` (from `hostile_sweep.rs`, the `O02` test) next to it. Add a `content_type.rs`
   test for the UEFI labels (the old `session.rs::content_type_policy`: `GET /boot/a.efi` gives `application/efi`, `/big.wim`
   gives `application/octet-stream`, driven through `httpkit::Session` with `content_types: uefi_content_type`).
7. **Environment variable.** The seeded loops now read `HTTPKIT_FUZZ_ITERATIONS`, not `PXEKIT_FUZZ_ITERATIONS`, in httpkit's tests.
   `docs/fuzzing.md` and `crates/pxekit-http/README.md` in pxekit mention the old name for the HTTP crate; `pxekit-dhcp` and `pxekit-tftp` still use their own.
   `docs/fuzzing.md` row `http_request_head` (`pxekit_http::parse_head` with `Limits::default()`) keeps working through the re-export.
8. **ROADMAP.** pxekit's `http.*` rows cite `crates/pxekit-http/tests/...` paths. After step 6 those tests live in httpkit
   (`D:\code\httpkit\crates\httpkit\tests\...`), so each row's Test cell changes to name the httpkit tests; the pointer table
   at the end of this file says which httpkit rows close which. `docs/sweeps/http.md` is the original sweep; httpkit's `docs/evidence.md`
   records the re-run (77 of 83 mutants killed, the 6 survivors being the original's equivalent mutants).
9. **README.** `crates/pxekit-http/README.md` keeps the Boot URL row, the UEFI section and the sources it cites; the other rows move to httpkit's README.

### Verifying the switchover

In `D:\code\pxekit`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo doc --no-deps`
must pass, and `pxeserve`'s `tests/simclient.rs`, `server_loopback.rs` and the HTTP tests must give the same bytes as before (they
drive the same `Session`). If anything differs, the difference is in step 2 to 5, not in the moved code: it is byte-identical apart
from `Config::content_types`, and httpkit's whole suite and mutation re-run pass.

---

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
