# httpkit sources: the specification spine

Written 2026-12-05 (M0). **In primarysource** means a tool of the `primarysource` MCP server serves it, with a ref (the RFC
series: `rfc_*`). **On a branch** means the source is code in a sibling repository, not a specification. **Not read** means
no tool in this session returned it. Nothing here quotes a specification, and no row in `ROADMAP.md` takes a status code, a
section number, a limit or a normative sentence from memory.

## How the catalog was reached

- primarysource tool groups used: `rfc_*` (info, outline, read, grep, errata). The RFC corpus answered every RFC row; the
  status of every document the old HTTP text could be confused with is in `docs/rfc-map.md`.
- primarysource also exposes itu, nist, usb, bluetooth, iso, gm, sae, fido, w3c and openspecs. None was searched: HTTP/1.1
  is an IETF document, and nothing in scope lives in those corpora.

## RFCs

All in primarysource, with status, successor and errata in `docs/rfc-map.md`. The facts that change what a reader of an
older HTTP source would assume:

| Source | Used for | State |
|---|---|---|
| RFC 9112 | message syntax, framing, persistence, smuggling | In primarysource, current, Internet Standard (STD 99); updated by RFC 9931 |
| RFC 9110 | semantics: methods, fields, statuses, Range | In primarysource, current, Internet Standard (STD 97) |
| RFC 6585 section 5 | the 431 status | In primarysource, current. **431 is not in RFC 9110** |
| RFC 3986 | percent-encoding, dot segments, malicious construction | In primarysource, current, Internet Standard (STD 66) |
| RFC 7230, 7231, 7232, 7233, 7234, 7235, 2616 | none | In primarysource, **obsolete**; do not cite |
| RFC 8446 | none | In primarysource, **obsolete** (RFC 9846 replaces it); `conn.tls.refused` cites RFC 9846 |

## Not RFCs

| Source | Used for | State |
|---|---|---|
| IANA HTTP registries: methods, status codes, field names (and the TLS `ContentType` registry that RFC 9846 section 5.1 points at) | the known-method set of `msg.method`, the status table of `resp.status`, the list of fields httpkit treats as singletons | Read 2026-12-13 through the `iana_*` tools: [registries.md](registries.md). The field name registry does not mark singletons |
| Linhart, Klein, Heled, Orrin, "HTTP Request Smuggling" (2005), cited by RFC 9112 as `[Linhart]`; Klein, "Divide and Conquer: HTTP Response Splitting", cited by RFC 9112 as `[Klein]` | background to the smuggling and splitting rows | **Not read.** Cited by RFC 9112 11.1 and 11.2; RFC 9112's own text is what the rows follow. No technique is described here from memory of those papers |
| Published smuggling and parser-differential research by others (conference papers, vendor advisories, test-suite repositories) | the shape of `smug.*` cases beyond what the RFCs say | **Not consulted.** Row `src.corpus` collects such cases raw, with URL, date and hash, before the rows that depend on them are closed; until then every `smug.*` case in `ROADMAP.md` is derived from an RFC 9112 sentence, not from a report |

## Catalogs surveyed for further bodies of work (2026-12-05)

Asked: does httpkit need any primarysource catalog beyond `rfc_*`, and are there standards to build on? Each corpus was
searched, and nothing was read in full.

| Corpus | Result | Use |
|---|---|---|
| `rfc_*` (RFC Editor, subject `http`: 202 current documents) | **Needed, and sufficient for the core.** The core set is RFC 9110, 9111, 9112, 3986. Extensions found that are current and in the corpus, with their status from `rfc_info`: RFC 9651 Structured Field Values (obsoletes RFC 8941), RFC 9530 Digest Fields (obsoletes RFC 3230; 2 verified errata), RFC 9292 Binary HTTP Messages, RFC 9205 Building Protocols with HTTP (BCP 56), RFC 10008 The QUERY Method (2026-06), RFC 10036 Incremental Forwarding of HTTP Messages (2026-08), RFC 9931 (updates RFC 9112). Others listed under the subject and not looked at: 9209 Proxy-Status, 9211 Cache-Status, 9218 Prioritization, 9421 Message Signatures, 9457 Problem Details, 8187 field-parameter encoding, 7239 Forwarded, 7240 Prefer, 7838 Alt-Svc, 6797 HSTS | Not built in v1 (`PLAN.md`). Candidates after v1, each its own decision: **RFC 9651** if httpkit ever reads a structured field (nothing in v1 does); **RFC 9530** for a `Content-Digest` on static files; **RFC 10008 QUERY** is a new method whose framing is ordinary 6.3 framing, so the `msg.method` known set must come from `src.iana` (row `src.new-rfcs`). RFC 9292 is not built; RFC 10036 mostly addresses intermediaries ([rfc-map.md](rfc-map.md)) |
| `w3c_*` (W3C and WHATWG living standards) | **Fetch** (`w3c:fetch`) and **URL** (`w3c:url`) are imported as WHATWG living standards. Fetch describes the *client*: how a browser parses a single `Range` header value (its 2.2.2) and how it builds requests. URL describes how a browser parses and normalises URLs, which differs from RFC 3986 | **Cross-check only, never normative for a server.** What clients send is what the `target.*` and `res.range.*` rows must tolerate. Read 2026-12-13: see "What browsers send" below |
| `openspecs_*` (Microsoft Open Specifications) | **Consumers, not sources.** MS-TSGU (Remote Desktop Gateway, "RDGHTTP") and MS-RPCH (RPC over HTTP) are HTTP-based protocols with unusual framing: two HTTP/1.1 connections per session, a custom method name (`RPC_CONNECT`, shown in MS-RPCH 2.1.1.1.1 by a search snippet), very large declared `Content-Length` values used as stream lengths, and an HTTP/1.0 fallback that uses `Content-Length` where chunked is unavailable (MS-TSGU 1.5.3). MS-WUSP requires `HEAD` and `GET` (range) on update content directories. MS-TSGU 1.4 cites obsolete RFC 7230 as its HTTP dependency | **Possible future consumers of httpkit's connection engine** (an RD Gateway or RPC-over-HTTP server in the `rdpkit` family would sit on a framing core like this one). They constrain the design in three ways the rows now anticipate: unknown methods must be framed and handed to the caller, not just refused (`smug.method-forms`, `body.stream`); a very large `Content-Length` is a valid stream length (`hdr.numerals`, `body.cl`); and the caller must be able to take over the connection after a response (a tunnel-like use that `conn.upgrade` does not offer in v1). No row depends on them. **Owner question D15**: is an RD Gateway server a planned consumer? If yes, a tunnelling hand-off row is needed |
| `iso_*` | Nothing for HTTP. The corpus holds the OSI reference model, transport and network service standards, CAN and UDS, and others; no HTTP, URI or MIME standard | none |
| `itu_*`, `nist_*`, `usb_*`, `bluetooth_*`, `fido_*`, `gm_*`, `sae_*` | Not searched: no HTTP content expected | none |
| IANA registries (HTTP methods, status codes, field names; TLS `ContentType`) | Served by the `iana_*` tools (not there at the 2026-12-05 survey). They hold the registered names and codes, **not** which fields are singletons | row `src.iana`: [registries.md](registries.md) |

Anything else (smuggling research, other servers' test suites) is not a primarysource catalog; see `src.corpus`.

## What browsers send (row `src.client-view`)

Read 2026-12-13 through the `w3c_*` tools from the copies fetched 2026-12-14 (the server's date): Fetch 2.2.1, 2.2.2,
2.2.5, 3.3.2, 4.6 (`w3c:fetch`) and URL 1.3, 4.1, 4.2, 4.4 (`w3c:url`). Both are WHATWG Living Standards and change without
a new version. **Cross-check only: nothing here obliges the server.** The last column is what the server does; the rows
of it that concern targets, ranges, validators and method case are pinned by the `src_client_view_*` tests.

| Browser behaviour | Where | httpkit today |
|---|---|---|
| Leading and trailing C0 controls and spaces are stripped, and tabs and newlines removed, before parsing | URL 4.4 | nothing to tolerate |
| In `http` and `https` URLs `\` is treated as `/` in the path, so no literal backslash arrives in a path | URL 4.4, path state | the sandbox refuses a literal backslash |
| `.` and `..` segments, including `%2e` spellings in either case, are resolved before sending | URL 4.1, 4.4 | refusing them costs a conforming browser nothing |
| `%2F`, `%5C` and other existing escapes are sent as written; a `%` not followed by two hex digits is also left as it is | URL 4.4, 1.3 | encoded separators `400` (sandbox); a bad escape `400` |
| Empty segments and a trailing `/` are kept | URL 4.4 | an empty segment is `400` and close; one trailing `/` is `404` (row `res.dirs`) |
| Non-ASCII is sent percent-encoded as UTF-8; space as `%20` | URL 1.3, 4.4 | non-ASCII names are `400` (sandbox profile); `%20` is served |
| `[`, `]` and a vertical bar are sent **unencoded** in a path | URL 1.3 (path percent-encode set) | `400`: they are not RFC 3986 `pchar` |
| `[`, `]`, `{`, `}`, `^`, backtick, backslash and the vertical bar are sent unencoded in a query | URL 1.3 (query sets), 4.4 | `400`, so `?a[]=1` is refused. RFC 9112 3.2 paragraph 4 permits the refusal; whether to tolerate it is an open choice |
| A download or media request sends `Range: bytes=first-` or `bytes=first-last` | Fetch 2.2.2, 2.2.5 | served as `206` |
| A script can send a suffix range; only a range with a first position, in a value of at most 128 bytes, is CORS-safelisted | Fetch 2.2.2 | suffix ranges are served; cross-origin, see the preflight row |
| `Accept-Encoding: identity` is added to a request with `Range` | Fetch 4.6 | the field is ignored, which is fine |
| `If-None-Match` and `If-Modified-Since` are added from a cached `ETag` or `Last-Modified` | Fetch 4.6 | sent only when the provider supplies them (`httpkit-cli` does); then `304` |
| Only `DELETE`, `GET`, `HEAD`, `OPTIONS`, `POST`, `PUT` are uppercased for a script; other methods go as written | Fetch 2.2.1 | `patch` in lowercase is `501` |
| A cross-origin request that is not CORS-safelisted is preceded by an `OPTIONS` preflight | Fetch 2.2.2, 3.3.2 | `OPTIONS` is `405`, so such a request fails in the browser (decision D8) |

What the `target.*` and `res.range.*` rows **must tolerate**: `%20` and other escapes as sent, a query of `pchar`
characters, one trailing `/` (answered `404`), `bytes=first-`, `bytes=first-last`, suffix ranges, and the
`Accept-Encoding: identity` sent with them. **Refused although a browser sends them unencoded**: `[`, `]` and `|` in a
path, and those, `{`, `}`, `^`, the backtick and the backslash in a query; also non-ASCII names, which the sandbox
profile refuses. RFC 3986 excludes the characters and RFC 9112 3.2 paragraph 4 permits the refusal. Tolerating any of
them is the owner's choice.

## The in-progress crate, on branch `http`

| Source | Used for | State |
|---|---|---|
| `D:\code\pxekit`, branch `http`, crate `crates/pxekit-http`, commit `0eede5c` ("Add pxekit-http: sans-I/O HTTP/1.1 server core for UEFI HTTP Boot"), read through the worktree `D:\temp\claude\pxe-http` on 2026-12-05 | the starting design: `Session` state machine, strict request-head parser, single-range evaluation, path sanitizer, boot-URL builder; its tests (`parser`, `smuggling`, `fuzz`, `range`, `sandbox`, `session`, `response`, `boot_url`) | **On a branch, not merged, still in development.** Read only, not edited. It is a source of design and of test vectors, not of specification: where its README says a behaviour is required by an RFC, the row in `ROADMAP.md` re-derives the claim from the RFC text. `docs/migration.md` records what moves where |
| `D:\code\pxekit\PLAN.md`, `ROADMAP.md` (rows `http.*`), `docs/rfc-map.md`, `docs/sources.md` | the row grammar, the hostile-input stance, the owner-decision format, the boundary with the UEFI HTTP Boot layer | In the working tree, read 2026-12-05 |

pxekit's own sources file marks the UEFI specification's HTTP Boot text as the authority on what a boot client sends; that
text is `pxekit`'s source, not this repository's. httpkit is a general server: no row here depends on UEFI behaviour, and
anything UEFI-specific is `pxekit-http`'s (`docs/migration.md`).

## Non-source constraints

- The owner's portfolio rule for Rust projects (recorded in `D:\code\PORTFOLIO.md` for `tlskit`, `certpath`, `x509kit`,
  `pemkit`) is first-party code only: no third-party dependency. httpkit follows it: `std` only, no `unsafe`
  (`Cargo.toml` lint table), no async runtime. A dependency on a sibling first-party crate needs the owner's decision
  (D9 in `ROADMAP.md`).
- `tlskit` exists as a sibling (`D:\code\tlskit`; created 2026-12-04 per the portfolio). httpkit does not depend on it and
  was not checked against its code: the seam is described in `PLAN.md`.

## Read for the enrollment study (2026-12-15)

| Source | Used for | State |
|---|---|---|
| `D:\code\pkikit\PLAN.md` (written 2026-12-14), sections 3, 4 and 5 | what a Rust EST client or server would ask of httpkit; the points where it and the RFCs disagree | Read-only, in the working tree. Findings in [enrollment.md](enrollment.md) section 6 |
| `D:\code\tlskit\ROADMAP.md`, rows on exporters and channel bindings | whether `tls-unique` and `tls-exporter` exist in the TLS sibling | Read only as rows marked `[ok]`; the code was not checked |
