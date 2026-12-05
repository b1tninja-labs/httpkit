# Where every RFC claim in this repository comes from

Every row was read through the `primarysource` `rfc_*` tools (`rfc_info`, `rfc_outline`, `rfc_read`, `rfc_grep`,
`rfc_errata`) on 2026-12-05. No number, section or status here is from memory. Specifications outside the RFC series are
in [sources.md](sources.md). "Errata" counts are as the tool reported them; the verified ones that touch a row are listed
in "Errata that matter". A section marked with a dagger in `ROADMAP.md` was located through `rfc_outline` (its number and
title are verified, its text was not read) and must be read before a row that cites it is built.

## The HTTP set

The current HTTP specification is three documents plus the version mappings. `rfc_info` on each, 2026-12-05:

| Document | Title | Status | Published | Errata (at reading) | Used for |
|---|---|---|---|---|---|
| RFC 9110 | HTTP Semantics | Internet Standard (STD 97), current; obsoletes RFC 2818, 7231, 7232, 7233, 7235, 7538, 7615, 7694 and portions of RFC 7230 | 2022-06 | 6 verified | methods (9), fields (5), statuses (15), Range (14), Host (7.2), Content-Length (8.6), Date (6.6.1), Expect (10.1.1), the length and path security considerations (17.3, 17.5, 17.15) |
| RFC 9112 | HTTP/1.1 | Internet Standard (STD 99), current; obsoletes RFC 7230 (part); **updated by RFC 9931** | 2022-06 | 2 verified | message syntax and parsing (2), request line and target (3), field syntax (5), body length (6), chunked (7.1), persistence and tear-down (9), smuggling and splitting (11.1, 11.2) |
| RFC 9111 | HTTP Caching | Internet Standard (STD 98), current; obsoletes RFC 7234 | 2022-06 | 0 verified (4 on file) | **not built** (httpkit is an origin-server core, not a cache); listed because RFC 9110 sends readers to it for `Cache-Control` and heuristic cacheability |
| RFC 9931 | Security Considerations for Optimistic Protocol Transitions in HTTP/1.1 | Proposed Standard, current; **updates RFC 9112 and RFC 9298** | 2026-03 | none | concerns the HTTP/1.1 `Upgrade` mechanism. httpkit v1 never upgrades (`conn.upgrade`), so no behaviour row cites it, but it **changes the document the framing rows cite**: read it before any `Upgrade` support is built |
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

## Not read

`rfc_search` was not used to look for HTTP extensions beyond the set above. In particular the following were not read and
no row relies on them: the HTTP method, status code and field name registries (IANA, see `sources.md`), RFC 9110 section
13.2 (evaluation of preconditions) and 10.1.4 (`TE` and transfer-coding grammar), which the conditional-request and
transfer-coding rows must read before they are built, and any Digest, Cookie, authentication-scheme, compression or
WebSocket RFC (none is in scope). RFC 9112 itself cites `[Linhart]` (Linhart, Klein, Heled, Orrin, "HTTP Request
Smuggling") for request smuggling and `[Klein]` for response splitting; neither is an RFC and neither is in a corpus here.
