# IANA registries httpkit's tables depend on

Read on 2026-12-13 through the `iana_*` tools of the `primarysource` MCP server (row `src.iana`). The tools serve that
server's imported copy of each registry file; nothing was fetched from iana.org in this session and no copy is kept in this
repository. "File updated" is the registry's own date, "fetched" is when the copy was imported, "file sha256" is the prefix
`iana_list` reports for the file, and "span" is the prefix `iana_cite` reports for the registry cited.

| Registry | Ref | File updated | Fetched | File sha256 | Span |
|---|---|---|---|---|---|
| HTTP Method Registry | `http-methods§methods` | 2026-06-17 | 2026-12-05 | `386da5fe7cd1` | `63dc8ed527f0593d` |
| HTTP Status Codes | `http-status-codes§http-status-codes-1` | 2025-09-15 | 2026-12-05 | `de9ad5364fd0` | `0b884a80afc1e7b4` |
| HTTP Field Name Registry | `http-fields§field-names` | 2026-11-02 | 2026-12-05 | `a27974259089` | `96648079c101e61e` |
| TLS ContentType | `tls-parameters§tls-parameters-5` | 2026-11-05 | 2026-12-05 | `aa977bbbf319` | `ec61604e875db63f` |

## Methods

The registry holds 40 methods and the reserved name `*` (registration procedure: IETF Review).

Safe in the registry: `GET`, `HEAD`, `OPTIONS`, `PRI`, `PROPFIND`, `QUERY`, `REPORT`, `SEARCH`, `TRACE`.

Compared with `crates/httpkit/src/request.rs` (`Method` and `KNOWN_UNSERVED`):

- The code knows 9 names: `GET` and `HEAD` are served; `POST`, `PUT`, `DELETE`, `CONNECT`, `OPTIONS`, `TRACE` and `PATCH`
  are answered `405`. All 9 are registered. The code has no name the registry lacks.
- 31 registered methods are not known to the code and are answered `501`: `ACL`, `BASELINE-CONTROL`, `BIND`, `CHECKIN`,
  `CHECKOUT`, `COPY`, `LABEL`, `LINK`, `LOCK`, `MERGE`, `MKACTIVITY`, `MKCALENDAR`, `MKCOL`, `MKREDIRECTREF`,
  `MKWORKSPACE`, `MOVE`, `ORDERPATCH`, `PRI`, `PROPFIND`, `PROPPATCH`, `QUERY`, `REBIND`, `REPORT`, `SEARCH`, `UNBIND`,
  `UNCHECKOUT`, `UNLINK`, `UNLOCK`, `UPDATE`, `UPDATEREDIRECTREF`, `VERSION-CONTROL`.

That difference is not a conformance fault. RFC 9110 9.1 paragraph 10 says a method that is unrecognized **or not
implemented** SHOULD be `501`. Which registered names belong to the "known" set of `msg.method` (and so get `405`) is a
design choice; the registry does not make it. **Frozen** (row `src.iana`): served `GET`, `HEAD`; known and unserved
`CONNECT`, `DELETE`, `OPTIONS`, `PATCH`, `POST`, `PUT`, `TRACE`; every other token unknown.

`PRI` is the first word of the HTTP/2 connection preface (RFC 9113 3.4 paragraph 4). The method is judged before the
version, so the preface is answered `501` and the connection closed, not `505`.

## Status codes

Compared with `Status` and `StatusLine` in `crates/httpkit/src/response.rs` (as of commit `c28274b`):

- The server emits `100` (a literal in `session.rs`), the 11 `Status` codes (`200`, `206`, `400`, `404`, `405`, `414`,
  `416`, `431`, `500`, `501`, `505`) and the 4 `StatusLine` codes (`304`, `412`, `413`, `417`). All 16 are registered, and
  each reason phrase equals the registry's description. No wrong code or phrase.
- Two codes of the `resp.errors` row are never emitted: `408` Request Timeout and `411` Length Required. Both are
  registered. `408` belongs to the deadline rows (`conn.timeouts`, `hdr.slow`), which are `[open]`.
- `Status::from_error_code` turns any code it does not list into `400`, so a later error path answering `408` or `411`
  through it needs an arm there.

`104` is a temporary registration whose entry says it expires 2026-11-13. httpkit does not use it.

## Field names

The registry holds 260 records (259 names and the reserved `*`). Its columns are name, status, structured type, references
and comments. **It does not say whether a field is a singleton or a list**, so the list of singleton fields that the
`src.iana` row expects to freeze from it cannot come from it. The source for that is each field's definition
(RFC 9110 5.5 paragraphs 6 and 7 define the two kinds).

Names the server code reads or writes, all `permanent`: `Accept-Ranges`, `Allow`, `Connection`, `Content-Length`,
`Content-Range`, `Content-Type`, `Date`, `ETag`, `Expect`, `Host`, `If-Match`, `If-Modified-Since`, `If-None-Match`,
`If-Range`, `If-Unmodified-Since`, `Last-Modified`, `Range`, `Transfer-Encoding`. `Close` is registered as reserved.

**Frozen** (row `src.iana`): the singleton fields the crate reads are the first six rows of this table, and what it does
when one is repeated:

| Field | Code | Basis |
|---|---|---|
| `Host` | any second line is `400`, equal or not | RFC 9112 3.2 paragraph 6 |
| `Content-Length` | equal values are accepted as one, different values are `400` | RFC 9112 6.3 item 5; RFC 9110 8.6 paragraph 13 |
| `Range` | two lines: `Range` is ignored | RFC 9110 14.2 paragraph 6 (MAY ignore or reject an invalid specifier) |
| `If-Modified-Since`, `If-Unmodified-Since` | ignored | RFC 9110 13.1.3 paragraph 6, 13.1.4 paragraph 6 |
| `If-Range` | `Range` is ignored | a repeated singleton |
| `Content-Type` | equal values are accepted, different values are `400` | RFC 9110 8.3 paragraph 7 |
| `If-Match`, `If-None-Match`, `Expect`, `Connection`, `Transfer-Encoding` | all lines read as one list | RFC 9110 5.3 |

The last row is the list-based fields the crate reads. `Request::combined_header` joins the lines of one for a caller.

## TLS ContentType

`22` is `handshake` (reference RFC 9846), the value `conn.tls.refused` relies on. RFC 9931 6.1 adds that `22` is not an
allowed character in an HTTP/1.1 method, so a compliant server treats it as a parse error and closes.
