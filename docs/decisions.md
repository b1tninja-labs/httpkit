# Decisions waiting for the owner

Checked on 2026-12-27 against `main` at `eaaf49b`. Nothing here is decided. Answer by number, for example "1 yes, 2 yes,
..., batch yes". Entries 1 to 4 concern the next release; 5 to 8 can wait.

One fact changes several older documents: **httpkit 0.2.0 is already on crates.io** (2026-12-21, from `fc6695b`). `redirect`,
`uri`, `client::exchange_to`, `client::Deadline` and the `Debug` redaction are not in it.

## 1. When a redirect goes to another origin, which of the caller's header fields should be dropped?

**Decided 2026-12-27 by the owner: (c), and built.** The text below describes the state before the change.

Today only `Authorization`, `Cookie`, `Proxy-Authorization` and names the caller lists are dropped. `Referer` and `Origin`
go along. So do `X-API-Key`, `API-Key`, `X-Auth-Token`, `X-CSRF-Token` and `X-Amz-Security-Token`, which the crate treats as
secrets when printing but forwards to the new origin.

- Options: (a) keep; (b) also drop the five key fields; (c) also drop those five, `Referer` and `Origin`.
- **Recommend (c).** RFC 9110 15.4 paragraph 6 asks a client to consider removing caller-added credentials, and names
  `Referer` and `Origin` among fields to remove when the implementation generated them (httpkit generates neither). Section
  10.1.3 paragraph 9 forbids `Referer` from a secure page over plain HTTP, which can happen today if the caller allows
  `https` to `http`.
- Cost: a server that needs `Origin`, `Referer` or a key on the second origin fails, and there is no opt-out unless one is
  added.
- Files: `crates/httpkit/src/redirect.rs:343-367`, `crates/httpkit/src/redact.rs:12-22`.

## 2. Should the redaction and redirect work be released now, and as which version?

**The owner asked on 2026-12-27 for 0.2.1 to be prepared.** It is not tagged. Entry 4 is decided; batch item b changes
behaviour only.

The published 0.2.0 derives `Debug` on requests and responses, so `{:?}` prints `Authorization` and cookies. The fix is
unreleased.

- Options: (a) 0.2.1 after entries 1, 3, 4 and the batch; (b) 0.3.0; (c) hold for more features.
- **Recommend (a).** The public API changes are additions only, so users of `"0.2"` get the fix without editing anything.
  Cost: `Debug` output text changes in a patch release, and the new API is then fixed for 0.2.x.
- Before tagging: `main` is 4 commits ahead of `origin/main` (as last fetched); `README.md:8` and `docs/publishing.md` still
  describe the pre-publish state; `CHANGELOG.md:29` has an empty "Unreleased (0.2.0)" heading (removing it needs
  `PROJECTHUB_ALLOW_HEADING_LOSS=1`; `crates/httpkit/CHANGELOG.md` has a copy).
- Files: `CHANGELOG.md:3-31`, `.github/workflows/release.yml` (a `v*` tag publishes).

## 3. Should a 307 or 308 redirect to another origin resend the request body without being asked?

**Decided 2026-12-27 by the owner: (b), and built, for every status that keeps the body.** The text below describes the
state before the change.

It does today. The caller's predicate is told both facts and can refuse, but a predicate that returns `true` sends the body
to whatever `Location` names.

- Options: (a) keep; (b) refuse unless the policy opts in, as `https` to `http` already does.
- **Recommend (b).** RFC 9110 15.4 paragraph 4 makes automatic following optional and asks for care with unsafe methods; 307
  forbids changing the method (15.4.8), so the only safe choices are resend or stop. Cost: uploads that redirect to a storage
  host need one more policy call. Unsafe methods without a body (`DELETE`) would still be left to the predicate.
- Files: `crates/httpkit/src/redirect.rs:60-62`, `:332-342`.

## 4. May `redirect::Step` and `uri::Scheme` gain variants later without breaking callers?

**Decided 2026-12-27 by the owner: (b), and built.**

Both are exhaustive public enums and neither has been published, so this is free only until the release.

- Options: (a) keep both; (b) mark `Step` `#[non_exhaustive]` only; (c) mark both.
- **Recommend (b).** A redirect may one day need a third outcome. `Scheme` is `http` or `https` by design and callers
  benefit from an exhaustive match. Cost: a `match` on `Step` outside the crate needs a wildcard arm.
- Files: `crates/httpkit/src/redirect.rs:161-168`, `crates/httpkit/src/uri.rs:284-291`.

## 5. Should httpkit learn HTTP authentication for certificate enrollment (EST)?

This is Q1 and Q2 of the enrollment study. No Rust program that needs it exists (`D:\code\estkit` does not exist, and
`pkikit/PLAN.md` D6 says to start one when a named program needs it).

- Options: (a) not now; (b) parse challenges and encode Basic; (c) Basic plus Digest parsing.
- **Recommend (a).** EST's requests can already be sent with plain header fields. Cost: the first EST client writes its own
  `401` and `Retry-After` handling.
- If (a), Q3, Q4 and Q6 to Q10 need no answer now. Q5 (redirect helper) is **overtaken**: `redirect` exists. Q9's proposed
  milestone M8 is now used by the `client.*` rows.
- Files: `docs/enrollment.md:139-165`, `:225-251`; `PLAN.md` "What is deliberately not built".

## 6. Should the server connection offer two checks a TLS program would otherwise get wrong?

The checks (O1) are: give the peer identity only on a secure connection (`secure_peer`), and compare the request's host with
the TLS name (`host_is`). Neither exists. "Into 0.2" in the proposal is overtaken, since 0.2.0 shipped without them.

- Options: (a) add both; (b) document the rules only.
- **Recommend (a)**, in any later release. Cost: two methods to support with no TLS server consumer found yet.
- With it, accept the proposal's defaults: no post-handshake client certificates on HTTP (O2); the client's `Host` rule stays
  documentation (O3); TLS 1.2 is allowed, without channel binding in the first version (O6); rows go in `ROADMAP.md` under a
  new milestone (O7).
- Files: `docs/tls-seam.md:70-82`, `:283-298`; `crates/httpkit/src/conn.rs`.

## 7. Where should the code that joins httpkit to tlskit live?

This is O4 and O5.

- Options: (a) in each program; (b) a sibling crate `httpkit-tls`; (c) inside tlskit's member crates.
- **Recommend (a)** until a second program needs it, and ask tlskit for two things on `tls::Server`: the client's certificate
  chain and a key exporter. Cost: each program writes its own loop.
- Partly **overtaken**: `tlskit-io` now has `Read + Write` on `TcpDriver`, its TLS 1.2 server engine has an exporter, and
  httpkit's client documentation now shows the truncated-close rule. tlskit's server roles are still its own open D3.
- Files: `docs/tls-seam.md:276-281`, `:288-296`; `ROADMAP.md` D13.

## 8. Should httpkit be registered in `PORTFOLIO.md`?

It is published and other projects depend on it, but it has no registry row, tier or wave (D11).

- Options: (a) register it as a shared library; (b) leave it out.
- **Recommend (a).** Cost: an edit in the workspace repository, and `projecthub sync` will then expect the matrix and issues
  to agree.
- Files: `ROADMAP.md` D11, `docs/plan.md`.

## Batch: accept all with one "yes", or name the exceptions

| | Proposal | Where |
|---|---|---|
| a | Keep `POST` becoming `GET` on 301 and 302. RFC 9110 15.4.2 and 15.4.3 allow it; 307 and 308 preserve the method. | `redirect.rs:325-331` |
| b | When an `OPTIONS` redirect's `Location` has an empty path and no query, send `*`, not `/` (RFC 9112 3.2.4 paragraphs 3 and 5). Needs a small change before release. | `uri.rs:433-435`, `redirect.rs:314` |
| c | `100-continue`: no change before release. `response_started()` cannot tell a `100` from the start of a final response; add an accessor when a caller needs it. Such a caller may send the body after a time limit (RFC 9110 10.1.1 paragraph 11). | `client.rs:695-704` |
| d | Keep custom sensitive names visible in `redirect.spec()`'s `Debug`. It is now documented; hiding them would mean changing `RequestSpec`. | `redirect.rs:107-116`, `:255-258` |
| e | Keep `HttpUri`'s `Display` showing the query. It is the URI itself, it is documented, and `Debug` hides it. | `uri.rs:319-320` |
| f | Confirm the provisional positions D2 to D8, D10, D12 and D15, all as built or as written. | `ROADMAP.md:192-214` |
| g | Reword `body.refused` to what was built: refuse with `400` or `501` and close, or (opt-in) discard and answer normally. | `ROADMAP.md:86`, `body.rs:11-20` |
| h | Reword `target.profile`: the session always uses `Portable`; others are chosen through `sanitize_path_with`. A `Config` field would break callers. | `ROADMAP.md:148` |
| i | Reword `res.range.dos` and `hdr.range-count`: several ranges are ignored without allocation, so no `max_ranges` limit (which `Limits` cannot gain) is needed. | `ROADMAP.md:157`, `:161`, `range.rs` |
| j | Drop the `plan.stubs` requirement that stubs exist before any module; the modules are built. Name tests as rows are worked. | `ROADMAP.md:49` |
| k | Keep the hostile corpus to URLs and hashes until a source's licence is checked (D14); `src.corpus` stays open. | `ROADMAP.md:51` |

## Already settled or overtaken: no answer needed

- **D1 (crate shape):** `httpkit` and `httpkit-cli` are published that way.
- **D9 (how pxekit depends on httpkit):** pxekit uses a path dependency and its CI checks httpkit out beside it. Moving to a
  crates.io version is possible now and is pxekit's change.
- **`mig.facade`, `mig.dedupe`:** done in pxekit (`b8ddfb8`); `pxekit-http` holds only the boot URL and content type code.
- **`mig.gate`, `mig.differential`, `mig.preset`, `mig.rollback`:** overtaken. They guard or check a switch that has happened,
  from a plan against an older pxekit branch. The rows still read `[open]`, as does `mig.rows`, although pxekit's `http.*`
  rows that were checked already name httpkit tests. Closing them is a documentation edit (`ROADMAP.md:174-180`,
  `docs/migration.md`).
- **`hdr.status`:** `431` is built and pxekit's `http.status` row agrees; covered by batch f (D2).
- **`resp.length`:** still open, but it is test work, not a decision.
