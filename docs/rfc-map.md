# Where every RFC claim in this repository comes from

Every row was read through the `primarysource` `rfc_*` tools (`rfc_info`, `rfc_outline`, `rfc_read`, `rfc_grep`,
`rfc_errata`) on 2026-12-05. No number, section or status here is from memory. Specifications outside the RFC series are
in [sources.md](sources.md). "Errata" counts are as the tool reported them; the verified ones that touch a row are listed
in "Errata that matter". A section added to `ROADMAP.md` without being read is marked there with a dagger, and a test
refuses the mark in the matrix (row `src.read-daggers`).

## The HTTP set

The current HTTP specification is three documents plus the version mappings. `rfc_info` on each, 2026-12-05:

| Document | Title | Status | Published | Errata (at reading) | Used for |
|---|---|---|---|---|---|
| RFC 9110 | HTTP Semantics | Internet Standard (STD 97), current; obsoletes RFC 2818, 7231, 7232, 7233, 7235, 7538, 7615, 7694 and portions of RFC 7230 | 2022-06 | 6 verified | methods (9), fields (5), statuses (15), Range (14), Host (7.2), Content-Length (8.6), Date (6.6.1), Expect (10.1.1), the length and path security considerations (17.3, 17.5, 17.15) |
| RFC 9112 | HTTP/1.1 | Internet Standard (STD 99), current; obsoletes RFC 7230 (part); **updated by RFC 9931** | 2022-06 | 2 verified | message syntax and parsing (2), request line and target (3), field syntax (5), body length (6), chunked (7.1), persistence and tear-down (9), smuggling and splitting (11.1, 11.2) |
| RFC 9111 | HTTP Caching | Internet Standard (STD 98), current; obsoletes RFC 7234 | 2022-06 | 0 verified (4 on file) | **not built** (httpkit is an origin-server core, not a cache); listed because RFC 9110 sends readers to it for `Cache-Control` and heuristic cacheability |
| RFC 9931 | Security Considerations for Optimistic Protocol Transitions in HTTP/1.1 | Proposed Standard, current; **updates RFC 9112 and RFC 9298** | 2026-03 | none | optimistic protocol transitions. Its addition to RFC 9112 (section 8) is about `CONNECT`: a proxy server MUST close the connection when it rejects one. httpkit is not a proxy and closes after every `405` it gives `CONNECT`. httpkit v1 never upgrades (`conn.upgrade`); read sections 6 and 7 before any `Upgrade` support is built |
| RFC 6585 | Additional HTTP Status Codes | Proposed Standard, current; updates RFC 2616 | 2012-04 | 0 verified (1 on file) | **431 Request Header Fields Too Large** (section 5, which also says a 431 response MUST NOT be stored by a cache). 431 is not in RFC 9110; it is the status the header-size rows use unless owner decision D2 says 400 |
| RFC 9113 | HTTP/2 | Proposed Standard, current; obsoletes RFC 7540, 8740 | 2022-06 | 1 verified | **not built**, deliberately (`PLAN.md`) |
| RFC 9114 | HTTP/3 | Proposed Standard, current | 2022-06 | 3 verified | **not built**, deliberately; needs QUIC |
| RFC 1945 | HTTP/1.0 | Informational, current | 1996-05 | 1 verified | the HTTP/1.0 client behaviour a server may meet; RFC 9112 appendix C.2 (title verified) records the differences. The server answers `HTTP/1.1` and honours 1.0 `keep-alive` per RFC 9112 9.3 |

## Supporting RFCs

| Document | Status | Used for |
|---|---|---|
| RFC 3986 URI: Generic Syntax | Internet Standard (STD 66), current; updated by RFC 7320, 8820; 2 verified errata | percent-encoding (2.1), dot-segment removal (5.2.4, verified by title), malicious construction (7.2, verified by title): the target-mapping rows |
| RFC 5234 ABNF | Internet Standard (STD 68), current; updated by RFC 7405 | the grammar notation of RFC 9110 and 9112 (collected ABNF: RFC 9112 appendix A, RFC 9110 appendix A) |
| RFC 8174 (BCP 14) | BCP, current; updates RFC 2119 | the meaning of the capitalised key words in every normative sentence a row quotes |
| RFC 9846 TLS 1.3 | Proposed Standard, current, 2026-07; **obsoletes RFC 8446**, and also RFC 5246 (TLS 1.2) | only for `conn.tls.refused`: section 5.1 lists the record `ContentType` `handshake(22)`, the octet a ClientHello begins with. httpkit contains no TLS |

## Obsolete: do not cite

| Document | Status | Replaced by |
|---|---|---|
| RFC 2616 HTTP/1.1 | Draft Standard, **OBSOLETE**; 7 verified errata | RFC 7230 to 7235, then RFC 9110, 9111, 9112 |
| RFC 7230 Message Syntax and Routing | Proposed Standard, **OBSOLETE**, 8 verified errata | RFC 9110 and RFC 9112 |
| RFC 7231 Semantics and Content | Proposed Standard, **OBSOLETE** | RFC 9110 |
| RFC 7232 Conditional Requests | Proposed Standard, **OBSOLETE** | RFC 9110 (section 13) |
| RFC 7233 Range Requests | Proposed Standard, **OBSOLETE**, 3 verified errata | RFC 9110 (section 14) |
| RFC 7234 Caching | Proposed Standard, **OBSOLETE** | RFC 9111 |
| RFC 7235 Authentication | Proposed Standard, **OBSOLETE** | RFC 9110 (section 11) |
| RFC 2818 HTTP Over TLS | Informational, **OBSOLETE** | RFC 9110 |
| RFC 7540 HTTP/2 | Proposed Standard, **OBSOLETE** | RFC 9113 |
| RFC 8446 TLS 1.3 | Proposed Standard, **OBSOLETE** (RFC 9846 replaces it); 16 verified errata | RFC 9846 |

The answer to "is RFC 7230 to 7235 obsolete?": yes, all six are obsolete. RFC 7230 is obsoleted by RFC 9110 and RFC 9112
together, RFC 7231, 7232, 7233 and 7235 by RFC 9110, and RFC 7234 by RFC 9111. A reader who finds `RFC 7230` in an older
HTTP source is reading the superseded text; the rows here cite RFC 9110 and RFC 9112 only. RFC 2616 was already obsolete
before them (it is obsoleted by the six).

## Errata that matter

| Document | Erratum | Section | Effect on this repository |
|---|---|---|---|
| RFC 9110 | 7306, verified, technical | 14.1.1 | The printed ABNF `ranges-specifier = range-unit "=" range-set` disagrees with the example `bytes= 0-999, 4500-5499, -1000` in 14.1.2. The correction adds `OWS` after the `=`. `res.range.parse` accepts optional whitespace after `=` |
| RFC 9110 | 7138, verified, technical | 12.5.1 | A quality-value example table row is wrong (`text/html;level=3` is 0.3). httpkit does no content negotiation; noted so the table is not copied as a test vector |
| RFC 9110 | 7419 (technical, 8.3.2: `Accept-Encoding` should read `Accept-Charset`), 7105, 7109, 8268 (editorial) | 8.3.2, B.1, 15.4.9, B.2 | no behaviour change |
| RFC 9112 | 7744 (editorial, 1.2 and appendix A: `obs-text` is defined in RFC 9110 5.5, not 5.6.4), 8284 (editorial, a missing change note for 3.2.2) | 1.2, A | The ABNF reference for `obs-text` is RFC 9110 5.5. The 3.2.2 note records that an origin server uses the request-target's host over `Host` (the behaviour 3.2.2 paragraph 8 states) |
| RFC 6585 | 1 on file, not verified | | none relied on |

No verified erratum touches the framing sections the smuggling rows cite (RFC 9112 2.2, 3, 5, 6.1, 6.2, 6.3, 7.1, 9.3, 9.6
and 11.2; `rfc_read` printed "none on this section" for each).

## QUERY and Incremental (row `src.new-rfcs`)

Read 2026-12-13: RFC 10008 (Proposed Standard, 2026-06) sections 2, 3, 4; RFC 10036 (Proposed Standard, 2026-08) sections
1, 3, 4. RFC 10008 has no verified erratum (three reported, about examples and a cross-reference). Both decisions below
are this reading's, not the owner's.

**QUERY: no change to the method set or to field handling.**

- httpkit does not implement `QUERY`, so `501` stays the answer (RFC 9110 9.1 paragraph 10). Moving it to the known,
  unserved set would make it `405`; nothing in RFC 10008 asks for that.
- Today the request is refused on its request line and the connection closed, under either `BodyPolicy`. Its content is
  never framed or read, which RFC 9112 9.3 paragraph 7 allows (read the body or close). The crate's client sends any
  method token but `CONNECT`, so it can already send `QUERY`.
- If `QUERY` is ever implemented: the content and its media type are the query; the server MUST fail a request whose
  `Content-Type` is missing or inconsistent with the content (section 2 paragraph 3); `415`, `422` and `406` are the codes
  section 2.1 suggests; the method is safe and idempotent; `Range` and preconditions work as for `GET` (sections 2.6, 2.8);
  `Accept-Query` is a response field with Structured Fields syntax (section 3).
- A browser sends a CORS preflight before a cross-origin `QUERY` (section 4 paragraph 5).

**Incremental: no change.**

- `Incremental` is a request and response field, a Structured Fields Item holding a Boolean; other types are ignored
  (section 3 paragraph 2). Its forwarding requirements are addressed to intermediaries, and httpkit is not one.
- Section 3 paragraph 10 also speaks to HTTP implementations: one that cannot transfer content incrementally SHOULD use the
  field to reduce or disable buffering. httpkit hands out response bytes through `poll_transmit` as the caller takes them,
  and refuses request content or discards it as it arrives, so there is nothing to disable.

## Dagger sections read (row `src.read-daggers`)

Every section marked with a dagger in `ROADMAP.md` was read on 2026-12-13 (for RFC 9931, sections 4, 6 and 8), and
again on 2026-12-14 when the marks were replaced. The wording of these rows was changed to follow the text:

| Row | What the text says |
|---|---|
| `msg.version`, `smug.version-forms` | A higher minor version of a major version the recipient implements SHOULD be processed as the highest minor version it conforms to (RFC 9110 6.2 paragraph 8), so `HTTP/1.2` to `HTTP/1.9` should be served as `HTTP/1.1`. `505` is about the major version (15.6.6, 6.2 paragraph 7). D10 rests on the same misreading |
| `msg.fields.combine` | A repeated `Host` is `400` even with equal values (RFC 9112 3.2 paragraph 6). Two `Range` lines are ignored here, as `res.range.parse` says, not refused |
| `msg.fields.values` | obs-text is part of `field-vchar`, and a recipient SHOULD treat it as opaque data (RFC 9110 5.5 paragraphs 2, 4). Refusing it departs from a SHOULD |
| `smug.nul-ctl` | HTAB is a control that a field value may contain (RFC 9110 5.5 paragraph 2) |
| `smug.te-obfuscation` | A recipient MUST accept empty list elements, so a leading or trailing comma does not invalidate `chunked` (RFC 9110 5.6.1.2). Coding names are case-insensitive (RFC 9112 7 paragraph 2) and surrounding whitespace is not part of the value. A parameter on `chunked` SHOULD be an error (7.1 paragraph 6). The code already does all of this |
| `smug.host-absolute` | RFC 9110 4.2.4 paragraph 4 covers userinfo. Refusing a scheme the connection does not satisfy is RFC 9110 7.4 paragraph 3, not 4.2 |
| `conn.upgrade` | RFC 9931 adds to RFC 9112 a requirement about `CONNECT` (section 8), not about `Upgrade` |
| `target.split` | The rule to separate components before decoding is RFC 3986 2.4 paragraph 2; 2.1 only defines percent-encoding |
| `target.dots` | `remove_dot_segments` matches literal `.` and `..` only, so as an oracle over the raw path it does not flag `%2e%2e`; decode unreserved octets first (RFC 3986 2.3 paragraph 3). Refusing instead of removing is this crate's choice; RFC 9112 3.2 paragraph 4 is about invalid request lines |
| `res.range.parse` | A very large numeral is valid syntax that the recipient must handle without overflow (RFC 9110 14.1.2 paragraph 13); saturate it, as `res.range.single` says and the code does, rather than ignore the field |
| `res.cond`, D6 | The evaluation is built. D6 still says ignoring preconditions, as 0.1.0 does, is harmless for a server without validators. Only `If-Modified-Since` and `If-Unmodified-Since` MUST be ignored then (13.1.3, 13.1.4): `If-None-Match: *` on an existing representation MUST get `304` for `GET` and `HEAD` (13.1.2), and an `If-Match` list that matches nothing means the method MUST NOT be performed (13.1.1) |
| `src.client-view` | The single-range parser is in Fetch 2.2.2, not 4.3 (which calls it) |

`remove_dot_segments` has one verified erratum (7590, a stray hyperlink in an example), with no effect.

The other dagger rows (`msg.target.forms`, `body.stream`, `body.incomplete`, `smug.te-dup`, `resp.writer`, `resp.date`,
`conn.http10`, `target.decode`, `target.query`, `res.get-head`, `res.range.single`, `res.range.multi`, `res.content-type`,
`res.not-found`, `res.options`, `src.new-rfcs`) match the text read.

## Not read

`rfc_search` was not used to look for HTTP extensions beyond the set above. In particular the following were not read and
no row relies on them: any Digest, Cookie, authentication-scheme, compression or
WebSocket RFC (none is in scope). RFC 9112 itself cites `[Linhart]` (Linhart, Klein, Heled, Orrin, "HTTP Request
Smuggling") for request smuggling and `[Klein]` for response splitting; neither is an RFC and neither is in a corpus here.

## Redirects and URI references, read 2026-12-21

Read through `rfc_read` for `src/redirect.rs` and `src/uri.rs`. The tool reported no erratum on any of these sections.

| Section | Used for |
|---|---|
| RFC 9110 4.1, 4.2 | `URI-reference`; 8000 octets as the least to support; `http` and `https` URIs, default ports, empty host invalid, userinfo to be treated as an error (4.2.4 paragraph 4), normalisation (4.2.3) |
| RFC 9110 4.3.1 | the origin: scheme, host, port |
| RFC 9110 9.2 | safe methods, for what a predicate may want to refuse |
| RFC 9110 10.2.2 | `Location` is one URI-reference, resolved against the target URI; fragment inheritance |
| RFC 9110 15.4 | which statuses redirect, the method rules (307 MUST NOT change it), the fields to remove (paragraph 6), cycles (paragraph 7) |
| RFC 3986 3.1, 3.2, 4.1 to 4.3 (3.3 and 4 by their rules) | the grammar of scheme, authority and reference |
| RFC 3986 5 | base, the transform of 5.2.2, merge (5.2.3), `remove_dot_segments` (5.2.4), recomposition (5.3), the examples of 5.4 as tests |

## Enrollment over HTTP (EST), read 2026-12-15

`rfc_info` and `rfc_errata` on each, for `docs/enrollment.md`. None of these is built; they are listed so that nobody cites
the superseded text.

| Document | Status | Note |
|---|---|---|
| RFC 7030 EST | Proposed Standard, current; **updated by RFC 8951, RFC 8996, RFC 9908**; 3 verified, 4 held, 1 rejected errata | cites obsolete RFC 2616, 2617, 5785 |
| RFC 8951 | Proposed Standard, current; updates RFC 7030; no errata | `Content-Transfer-Encoding` deprecated: any value MUST be ignored (section 3 paragraph 2) |
| RFC 9908 | Proposed Standard, current (2026-01); updates RFC 7030 and RFC 9148 | CSR attributes only; no HTTP change |
| RFC 8996 (BCP 195) | current; updates RFC 7030 | TLS 1.2 replaces the TLS 1.1 floor (section 1.1 paragraph 1) |
| RFC 7617 Basic | Proposed Standard, current; obsoletes RFC 2617; 1 reported erratum (9174) | cites obsolete RFC 7235: read RFC 9110 section 11 |
| RFC 7616 Digest | Proposed Standard, current; obsoletes RFC 2617; 1 verified erratum (4495, editorial) | cites obsolete RFC 7235 |
| RFC 5929 | Proposed Standard, current; updated by RFC 9266 | `tls-unique` |
| RFC 9266 | Proposed Standard, current; updates RFC 5929 | `tls-exporter`; section 1: channel bindings for TLS 1.3 were deferred |
| RFC 8615 | Proposed Standard, current; obsoletes RFC 5785 | `/.well-known/` |
| RFC 8555 ACME | Proposed Standard, current; 12 verified errata | contrast only |

RFC 7030 verified errata 5904 and 5926 (`Transfer-Encoding: base64`) conflict with RFC 9112 section 6.1 paragraph 11 and with
RFC 8951; httpkit follows RFC 8951 and RFC 9112 and refuses the erratum's form.
