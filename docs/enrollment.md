# Certificate enrollment over HTTP: what belongs in httpkit

Written 2026-12-15. Documentation only: no code was written and `ROADMAP.md` is untouched. Every protocol statement below
was read through the `primarysource` `rfc_*` tools on 2026-12-15 (`rfc_info`, `rfc_outline`, `rfc_read`, `rfc_grep`,
`rfc_errata`); the status of each document is in `docs/rfc-map.md` ("Enrollment over HTTP"). Paragraph numbers are the
tool's `[§n¶m]` marks. Statements about this crate come from reading `crates/httpkit/src/{client,conn,response,date}.rs`
and `ROADMAP.md`; **no test was run for this document**, so "supported" below means "the code says so", and a row
that would prove it is drafted in section 4. Where a sibling repository is mentioned it was read, not edited: `D:\code\pkikit\PLAN.md`
(sections 3, 4, 5) and `D:\code\tlskit\ROADMAP.md` (rows on exporters and channel bindings, not checked in code).

## 1. The answer in short

- **EST is a thin HTTP profile.** Its whole HTTP surface is: three to six paths under `/.well-known/est[/label]/`, `GET`
  and `POST`, a handful of media types, base64 text bodies, `200`/`202`/`204`/`404`/`4xx`/`5xx`, `Retry-After`, a
  `401` challenge answered with Basic or Digest, and the TLS client certificate as identity. httpkit already moves all of
  those bytes (as opaque fields, any method, any status 200 to 599, request content as events, a per-connection
  caller value). What it does not have is **any understanding of the HTTP authentication framework**, a `Retry-After`
  reader, and a redirect policy.
- **The CSR, the CMS, the base64 codec and the ASN.1 are not httpkit's**, and neither is TLS, the channel binding value,
  the certificate path check or the issuance decision.
- **pkikit's server is Python** (`pkikit/PLAN.md` section 4), so none of this is needed by it from httpkit. The consumers
  are a Rust EST **client** (`estkit`, suggested in the same plan) and a Rust enrollment server if one is ever built.
  Every draft row in section 5 is therefore contingent on owner decisions Q1 and Q2 (section 8).

## 2. Documents and status (`rfc_info`, 2026-12-15)

| Document | Status | Relevance |
|---|---|---|
| RFC 7030 EST | Proposed Standard, current; **updated by RFC 8951, 8996, 9908**; 3 verified errata, 4 held, 1 rejected | the protocol |
| RFC 8951 | Proposed Standard, current; updates RFC 7030; no errata | **deprecates `Content-Transfer-Encoding` in EST**, requires plain base64 bodies |
| RFC 9908 | Proposed Standard, current (2026-01); updates RFC 7030, RFC 9148 | CSR attributes payload only; **no HTTP-level change** (section 3.2 changes the ASN.1 meaning of `type` and `values`; section 7 is OIDs only) |
| RFC 8996 | BCP 195, current; updates RFC 7030 among others | "Specific references to mandatory minimum protocol versions of TLS 1.0 or TLS 1.1 are replaced by TLS 1.2" (section 1.1 paragraph 1), so RFC 7030's "TLS 1.1 or later" reads TLS 1.2 or later |
| RFC 7617 Basic | Proposed Standard, current; obsoletes RFC 2617; 1 reported erratum (9174, undecided) | the scheme |
| RFC 7616 Digest | Proposed Standard, current; obsoletes RFC 2617; 1 verified erratum (editorial, 4495) | the scheme |
| RFC 9110 | Internet Standard, current; obsoletes RFC 7235 (among others) | the framework (section 11) and status codes; RFC 7617 and 7616 cite the obsolete RFC 7235, read it as RFC 9110 section 11 |
| RFC 9112 | Internet Standard, current; updated by RFC 9931 | framing; section 6.1 paragraph 11 and appendix B.5 matter below |
| RFC 5929 | Proposed Standard, current; **updated by RFC 9266** | `tls-unique` |
| RFC 9266 | Proposed Standard, current; updates RFC 5929 | `tls-exporter`, the TLS 1.3 channel binding |
| RFC 8615 | Proposed Standard, current; **obsoletes RFC 5785** | RFC 7030 cites RFC 5785 for `/.well-known/`; the current document is RFC 8615 |
| RFC 8555 ACME | Proposed Standard, current; 12 verified errata | **contrast only** (section 7) |

Errata on RFC 7030 (`rfc_errata`, status all): 3 verified, 4 held for document update, 1 rejected.

- **5904 and 5926 (verified, technical)** say `Content-Transfer-Encoding: base64` should read `Transfer-Encoding: base64`
  (sections 4.1.3 and appendix A.1 to A.4). **Do not implement them.** RFC 9112 section 6.1 paragraph 11 says a server
  that receives a transfer coding it does not understand SHOULD respond `501`, httpkit's `body.te.reject` and the client's
  `UnsupportedTransferCoding` refuse everything but `chunked`, and RFC 8951 section 3 paragraph 2 settles the question
  the other way: the base64 form applies "regardless of any Content-Transfer-Encoding header, and any value in such a
  header MUST be ignored". RFC 9112 appendix B.5 paragraph 1: "HTTP does not use the Content-Transfer-Encoding field of MIME".
- 8399 (verified, editorial): a typo in 4.4. 5107, 5108, 4384, 8397 (held) and 5779 (rejected): 5108 is applied by RFC 8951
  section 5 ("Servers MAY use the 'text/plain' content-type"); the others touch ASN.1 and a table label.

## 3. What EST asks of the HTTP layer, and who owns it

"httpkit today" is from reading the source (no test run). **Layer** names the owner:
`httpkit` (HTTP framing and fields), `tlskit` (TLS), `EST adapter` (the per-protocol translation between a request and an
RA decision: `pkikit`'s `est` module, or `estkit` for a Rust client), `codec` (CSR, CMS, base64, ASN.1: `enrollkit`,
`asn1core`, `signeddata`, `pemkit`), `RA` (who may be issued what).

| # | Requirement (side) | RFC reference | Layer | httpkit today |
|---|---|---|---|---|
| E1 | HTTPS MUST be used; TLS 1.1 or later (now 1.2 or later, RFC 8996) | 7030 3.3 ¶2; 8996 1.1 ¶1; 9110 4.2.2 ¶6 | tlskit + program | `conn` takes `Transport::Plain` or `Secure` from the program and reports it in every `RequestHead` (`conn.tls.seam`); the program must refuse `Plain`. `ClientConnection` has **no transport notion** (checked: `new(ClientLimits)` only) |
| E2 | Server MUST support path prefix `/.well-known/` and the name `est`; operations are path suffixes `/cacerts`, `/simpleenroll`, `/simplereenroll` (MUST), `/fullcmc`, `/serverkeygen`, `/csrattrs` (OPTIONAL) | 7030 3.2.2 ¶1, ¶2 | EST adapter | `conn` hands the program the raw path (no path mapping in `conn.rs`: `grep sandbox` finds none). The client accepts any origin-form target of `pchar`, `/` and `?` (`is_origin_form`), which includes `.well-known` |
| E3 | Optional extra path segment (CA label) between `est` and the operation; the label MUST NOT equal an operation segment; server MUST serve with and without it | 7030 3.2.2 ¶8 | EST adapter | nothing needed: routing is the caller's (`PLAN.md`: no router) |
| E4 | Methods: `GET` for `/cacerts` and `/csrattrs`; `POST` for `/simpleenroll`, `/simplereenroll`, `/fullcmc`, `/serverkeygen` | 7030 4.1.2 ¶1; 4.2 ¶1; 4.2.2 ¶1; 4.3 ¶1; 4.4 ¶1; 4.5.1 ¶1 | EST adapter | server: `conn` delivers any method with its head and content (`conn.api`, `[ok]`); a wrong method is the program's `405` + `Allow`. Client: any token method but `CONNECT` |
| E5 | Request `Content-Type: application/pkcs10` for enroll and re-enroll; `application/pkcs7-mime` with `smime-type` `CMC-request` for `/fullcmc` | 7030 3.2.4 ¶4 (Figure 6); 4.2.1 ¶3; 8951 3.2.2 | EST adapter | server: `head.header("content-type")` returns the raw value; **no media-type parser** (section 5, `field.media-type`). Client: caller supplies the field. A wrong type has no status in RFC 7030 (not found in 3.2.4, 4.2); `415` is defined by RFC 9110 15.5.16 (heading only; not read further) |
| E6 | Response types: `application/pkcs7-mime` (CA certs: 4.1.3 ¶2; enroll: with `smime-type` `certs-only`, 4.2.3 ¶2), `application/csrattrs` (4.5.2 ¶2), `multipart/mixed` (server key generation, 4.4.2 ¶1) | 7030 3.2.4; 5 ¶6 to ¶11 | EST adapter; codec | the program writes the field value as an opaque string. `multipart/mixed` bodies are out of scope (`PLAN.md`: no multipart v1; pkikit PLAN: serverkeygen out) |
| E7 | Bodies are base64 (RFC 4648 section 4) of DER, "regardless of any Content-Transfer-Encoding header, and any value in such a header MUST be ignored"; receivers SHOULD tolerate CR, LF, SP and HTAB inside the base64; senders need not insert any | 8951 3 ¶2; 3.1 ¶1; 3.2.1 to 3.2.5; 7030 4.1.3 ¶2, 4.2.1 ¶3, 4.5.2 ¶2 (CTE text, superseded) | codec | httpkit delivers and sends content octets and treats `Content-Transfer-Encoding` as an ordinary field, never framing (`message.rs` checks only token and value text). **No base64 codec exists in httpkit** and none is wanted for EST |
| E8 | Success is `200`; for `/cacerts` any other code means the client MUST abort | 7030 4.1.3 ¶1; 4.2.3 ¶1; 4.3.2 ¶1 | EST adapter | status exposed as `Response.status` (client) and chosen by the program (server) |
| E9 | Errors: `4xx` or `5xx`; a body is either a PKCS #7 response or, when no content type is set, plain human-readable text, and a server MAY use `text/plain` | 7030 4.2.3 ¶3; 4.4.2 ¶10; 8951 5.1, 5.2 | EST adapter | opaque; works |
| E10 | `202`: the server MUST include `Retry-After` "as defined for HTTP 503 responses", MAY include content; the client MUST wait at least that long, then repeat **the same request**; SHOULD log; server keeps the state | 7030 4.2.3 ¶4 | EST adapter (policy); httpkit (field syntax) | server can send it (`202` has a reason phrase; any other field name is accepted). Client sees the field lowercased in `Response.headers`. **No `Retry-After` reader**: the grammar is `HTTP-date / delay-seconds` (RFC 9110 10.2.3 ¶2 to ¶5, which describes it for `503` and `3xx`; its use on `202` is EST's addition). `date::parse_http_date` exists and would serve the date form. The wait itself is the caller's: nothing in the crate sleeps |
| E11 | If the client closes TLS while waiting, it opens a new connection, redoes the security checks and **recreates the CSR** to carry the new `tls-unique`; the key pair need not be regenerated | 7030 4.2.3 ¶5; 3.2.1 ¶3 | EST adapter + tlskit | a `ClientConnection` is one transport; a new connection is a new value: nothing in the way |
| E12 | `/csrattrs`: `200` with `application/csrattrs` when a response is available; `204` or `404` means not available; an empty SEQUENCE means the same | 7030 4.5.2 ¶1, ¶6 | EST adapter | opaque; `204` is written without content by `conn` (`(204 \| 304, _) => Discard`) |
| E13 | An optional operation the server lacks: the client treats `404` or `501` as "not implemented" | 7030 4.3.2 ¶3 | EST adapter | `404`/`501` are ordinary statuses |
| E14 | The server SHOULD NOT require client authentication for `/cacerts` or `/csrattrs` | 7030 4.1.2 ¶2; 4.5 ¶2; 3.2.2 ¶7 | EST adapter | nothing |
| E15 | Persistent connections are neither required nor precluded | 7030 3.2 ¶2 | httpkit | both engines keep connections alive (`conn.keepalive`, client `is_reusable`) |
| E16 | Server MAY demand HTTP client authentication in addition to, or when there is no, TLS client certificate; it rejects with `WWW-Authenticate`; the client retries with `Authorization` if it can, otherwise **MUST terminate the connection** | 7030 3.2.3 ¶1, ¶3; 2.2.3 ¶1; 9110 15.5.2 ¶1, ¶2; 11.6.2 ¶1 | httpkit (framework); EST adapter (policy) | fields are opaque to both engines. Nothing parses a challenge or credentials; nothing enforces "a `401` MUST carry a challenge" (checked: no `WWW-Authenticate` or `Authorization` string anywhere in `src/`) |
| E17 | Basic and Digest MUST only be used over TLS; clients SHOULD support both; the server "MUST NOT assume client support" for any scheme; the client MAY send an empty user name | 7030 3.2.3 ¶2, ¶4; 6 ¶1; 9110 17.16.1 ¶2 | httpkit (framework, Basic); a crypto crate (Digest hashing) | not built (`PLAN.md`: "No ... authentication schemes") |
| E18 | The client MUST NOT answer an HTTP authentication request until it has authorized the EST server (3.6); never before the server is authenticated (4.1.1 ¶3) | 7030 3.2.3 ¶5; 3.6 ¶1; 4.1.1 ¶3 | tlskit + certpath + EST adapter | none of httpkit's business, but see E1: the client cannot know it is secure |
| E19 | TLS client certificate authentication is RECOMMENDED; the server MUST support it; its authenticated identity (and any HTTP credentials) feeds authorization; an RA is a client whose certificate has `id-kp-cmcRA` | 7030 3.3.2 ¶1, ¶2, ¶5, ¶6; 3.7 ¶1, ¶2 | tlskit (handshake, request the certificate), certpath (validate), RA (decide) | `Connection::with_peer(cfg, transport, peer)` keeps a program value for the life of the connection and `peer()` returns it; "httpkit never looks at it". This is the seam for the peer identity. Whether that value is **per connection** (not per request) is by the code's structure; no test names it (row `est.http.peer`) |
| E20 | Identity and proof of possession are linked by putting the base64 `tls-unique` in the CSR `challenge-password`; the client SHOULD; if present the server MUST verify it, and MAY reject its absence; a server that requires it MUST list `challengePassword` in `/csrattrs`; renegotiation needs `secure_renegotiation` | 7030 3.5 ¶1, ¶4, ¶5; 4.2 ¶3; 4.5.2 ¶7 | tlskit (exposes the value), codec (CSR attribute), EST adapter (verify) | none; the HTTP layer never sees TLS. One property depends on httpkit: **the CSR must be submitted on the connection whose binding it carries**, so the same connection must carry the `401` retry (E21) |
| E21 | After a `401`, a retry on the **same** connection keeps the same TLS session and so the same `tls-unique` | derived from 7030 3.5 ¶1 and 3.2.3 ¶3 (not stated in the RFC) | httpkit | `conn`: a response sent while request content is still unread closes the connection (`early` in `respond`), so a program that answers `401` before reading a `POST` body forces a new TLS session and a rebuilt CSR. **Read to `End`, then answer** keeps it. The client may send a second request after a response when `is_reusable` |
| E22 | Redirects: a same-origin `3xx` SHOULD be followed without user input; a different origin needs a new TLS connection and all checks, plus user input for non-`GET`/`HEAD`; a CSR carrying `tls-unique` is rebuilt | 7030 3.2.1 ¶3; 3.6.1 ¶1, 3.6.2 ¶1; 9110 15.4 ¶4 to ¶6 | EST adapter | the client does not follow redirects (`PLAN.md`: not built; checked: no `Location` handling in `client.rs`). RFC 9110 15.4 ¶6 item 2.5 and ¶6 item 3: `Authorization` is a field to drop or reconsider on redirect |
| E23 | `/.well-known/est` is registered (suffix `est`) | 7030 5 ¶3 to ¶5; 8615 (obsoletes 5785) | none | nothing |
| E24 | CSR attribute payload (`id-ExtensionReq`, exactly one such attribute, extensions in a set of one; key type attribute rules) | 9908 3.2 ¶3 to ¶10 | codec | not HTTP |
| E25 | Proof-of-possession by CSR signature, `ChangeSubjectName`, re-enroll subject and SAN identical, renew versus rekey by comparing keys | 7030 4.2.1 ¶2, ¶4; 4.2.2 ¶2, ¶3 | codec + RA | not HTTP |
| E26 | Server-side key generation: `multipart/mixed` of `application/pkcs8` and `application/pkcs7-mime`; cipher suite confidentiality | 7030 4.4 ¶4, ¶5; 4.4.2 ¶1 to ¶9; 6 ¶11 | out of scope (pkikit PLAN section 3) | not built |

### What the verified facts change

1. **`Content-Transfer-Encoding` is dead in EST, and the verified errata point the wrong way for an HTTP/1.1 implementation.**
   Section 2 above. An implementation that "fixed" EST by sending `Transfer-Encoding: base64` would be refused by httpkit
   itself (`501`; `ClientError::UnsupportedTransferCoding`), correctly.
2. **The pkikit plan's list of what a Rust server would need from httpkit (`PLAN.md` line 159: "request body events, methods
   beyond GET and HEAD, a request handler and a way to carry the peer certificate identity") is mostly built in `conn`**: request content events
   (`Event::Body`, `Event::End`, `conn.api`), any method (`conn.api`), a program-driven handler loop (the program owns
   it), and `with_peer`. `Session` (the static layer) is `GET`/`HEAD` only; `conn` is not. What remains missing is the
   authentication framework (section 4 of this document).
3. **RFC 9908 changes nothing at the HTTP layer**, and neither does RFC 8951 beyond the base64 rules. Neither mentions
   `tls-unique`, `tls-exporter` or channel binding (`rfc_grep`: RFC 8951 no match; RFC 9908 matches only the
   `challengePassword` OID in examples). RFC 7030 section 3.5 therefore still says `tls-unique`.
4. **`tls-unique` has no TLS 1.3 definition.** RFC 9266 section 1: `tls-unique` "was found to be susceptible to the 'triple
   handshake vulnerability' without the extended master secret", and "the specification of channel bindings for TLS 1.3
   was deferred"; section 2 defines `tls-exporter` (label `EXPORTER-Channel-Binding`, empty context, 32 bytes), usable
   with TLS 1.3 and with TLS 1.2 only when the extended master secret is in use (paragraph 3). **No RFC in the corpus read
   says EST uses `tls-exporter`** (RFC 7030's update list is 8951, 8996, 9908 per `rfc_info`). This is the TLS and
   adapter layer's open point (pkikit D4), not httpkit's.
5. **The HTTP framework pieces are small and have a current home**: RFC 9110 section 11 replaced RFC 7235; RFC 7617 and
   RFC 7616 still cite the obsolete text.

## 4. The HTTP authentication framework, as httpkit would need it

Present state: `PLAN.md` lists "No ... authentication schemes. ... `WWW-Authenticate` and `Authorization` are fields the
caller can read and write as opaque values". Anything below changes that sentence and needs the owner (Q1).

| Piece | What the RFC says | Ref |
|---|---|---|
| Scheme name | `auth-scheme = token`, case-insensitive; schemes are defined elsewhere and registered | 9110 11.1 ¶1 to ¶3 |
| Parameters | either a comma-separated list of `auth-param = token BWS "=" BWS ( token / quoted-string )` or one `token68` (`1*( ALPHA / DIGIT / "-" / "." / "_" / "~" / "+" / "/" ) *"="`, no whitespace); names matched case-insensitively and **each name MUST occur once per challenge**; schemes must accept both token and quoted-string values | 9110 11.2 ¶1 to ¶6 |
| Challenge | `challenge = auth-scheme [ 1*SP ( token68 / #auth-param ) ]`; a `401` carries `WWW-Authenticate` with at least one; a `407` carries `Proxy-Authenticate` | 9110 11.3 ¶1 to ¶3 |
| `WWW-Authenticate` | `#challenge`; **may hold several challenges, and each challenge a comma-separated parameter list, and the field may occur several times**; a comma, whitespace, comma sequence is ambiguous but harmless; several members on one line are not interoperable everywhere | 9110 11.6.1 ¶2, ¶5, ¶9, ¶10 |
| Server duty | a server generating a `401` MUST send `WWW-Authenticate` with at least one challenge; valid but inadequate credentials get `403`; missing, invalid or partial credentials SHOULD get `401` | 9110 15.5.2 ¶1; 11.4 ¶3, ¶5 |
| Credentials | `credentials = auth-scheme [ 1*SP ( token68 / #auth-param ) ]`; `Authorization = credentials`; the client picks the challenge with the most secure scheme it understands | 9110 11.4 ¶1, ¶2; 11.6.2 ¶2 |
| Repeating a refused request | if the `401` repeats the same challenge after an attempt, the client SHOULD show the content rather than loop | 9110 15.5.2 ¶2 |
| Realm | `realm` marks a protection space (origin plus realm); "a sender MUST only generate the quoted-string syntax" for it | 9110 11.5 ¶1, ¶2, ¶5 |
| Secure connection | credentials need a secured connection first | 9110 17.16.1 ¶2 |
| Basic | challenge: scheme `Basic`, `realm` REQUIRED, `charset` OPTIONAL and only `"UTF-8"`, unknown parameters MUST be ignored; credentials: `token68` of base64 (RFC 4648 section 4) of `user-id ":" password`; the encoding of the octets is otherwise undefined (US-ASCII compatible); no control characters in either; **a user-id containing `:` is invalid**, the first colon splits; with `charset="UTF-8"` the user-id and password are NFC and UTF-8 (the recipient supports the RFC 7613 profiles) | 7617 2 ¶3 to ¶10, ¶16 to ¶24; 2.1 ¶1 to ¶4 |
| Basic credential reuse | the authentication scope is the URI up to the last slash of the path; a client MAY send preemptively within it | 7617 2.2 ¶1, ¶2 |
| Digest (parse only) | challenge parameters `realm`, `domain`, `nonce`, `opaque`, `stale`, `algorithm`, `qop`, `charset`, `userhash`; a sender MUST quote `realm`, `domain`, `nonce`, `opaque`, `qop` and MUST NOT quote `stale` and `algorithm`; an unknown `algorithm` means ignore that challenge; `qop` unrecognized options MUST be ignored; default algorithm `MD5` | 7616 3.3 ¶1 to ¶37 |
| Digest (compute) | needs MD5 or SHA-256 and a random client nonce; the rest of RFC 7616 (3.4 onward, security section 5) **was not read** | 7616 outline only |
| `Authentication-Info` | a response field for Digest finalisation; generic `#auth-param` | 9110 11.6.3 ¶1 to ¶3 |
| Proxy forms | `Proxy-Authenticate`, `Proxy-Authorization`, `407` | 9110 11.7 (section 11.7 not read; only 11.3 ¶2, ¶4, ¶6 and the Basic text) |

httpkit's rules (`std` only, no `unsafe`, no panics, nothing allocated from peer input beyond limits) imply: parsing and
Basic encode/decode fit; **Digest hashing does not**, because it needs a hash httpkit does not have. pkikit's plan
records `cryptokit` as unreviewed. Digest in httpkit would therefore be parse-only, with the computation supplied by the
caller, or left out (Q4).

## 5. Draft ROADMAP rows

Grammar of `ROADMAP.md`: `| Status | Obligation | Anchor | Test |`; the row id leads the Obligation cell, a milestone tag
closes it, `[open]` rows name an `#[ignore]` stub in `crates/httpkit/tests/roadmap_stubs.rs` (that file does not exist
yet: row `plan.stubs`). **These are drafts.** They are not in `ROADMAP.md`. Anchors cite sections read on 2026-12-15
("primarysource"); none uses a dagger because every section cited was read. The milestone tag `(M8, proposed)` is mine:
the matrix ends at M7. Rows marked "contingent on Q1" depend on lifting the `PLAN.md` sentence quoted in section 4.

### 5.1 Rows that belong to httpkit

| Status | Obligation | Anchor | Test |
|---|---|---|---|
| [open] | `auth.challenge`: parse the field lines of `WWW-Authenticate` (and `Proxy-Authenticate`) into challenges: **all** field lines are read, a line may hold several challenges, a challenge is a scheme and either one `token68` or a list of `auth-param`; scheme and parameter names are compared without regard to case; a parameter name repeated in one challenge is refused; a value is a `token` or a `quoted-string` (backslash escapes undone); the number of challenges, parameters and octets are `Limits` fields with defaults; input that does not parse is an error, never a partial list (M8, proposed; contingent on Q1) | RFC 9110 11.1 ¶1, 11.2 ¶2 to ¶6, 11.3 ¶3, 11.6.1 ¶2, ¶5, ¶9, ¶10 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::auth_challenge` (stub) |
| [open] | `auth.credentials`: parse `Authorization` (and `Proxy-Authorization`) into a scheme and a `token68` or a parameter list by the same grammar and limits as `auth.challenge`; a request with more than one `Authorization` field line is refused rather than merged (the field is a single `credentials`, RFC 9110 11.6.2 ¶2) (M8, proposed; contingent on Q1) | RFC 9110 11.4 ¶2, 11.6.2 ¶2 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::auth_credentials` (stub) |
| [open] | `auth.basic`: Basic credentials are encoded and decoded as `user-id ":" password` in RFC 4648 section 4 base64: the first colon splits, a user-id containing a colon is refused when encoding, a control character in either part is refused in both directions, decoding is bounded and rejects non-alphabet octets and bad padding, the byte encoding is the caller's (US-ASCII compatible) unless the challenge says `charset="UTF-8"`, in which case the caller is told so and httpkit does not normalise; a `Basic` challenge without `realm` is refused when parsed as such, an unknown parameter is ignored (M8, proposed; contingent on Q1, Q8) | RFC 7617 2 ¶5, ¶7, ¶16 to ¶24, 2.1 ¶1 to ¶2 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::auth_basic` (stub) |
| [open] | `auth.digest.parse`: a `Digest` challenge is read into its named parameters with the quoting rules of RFC 7616 3.3 ¶36 and ¶37; an unknown `algorithm` marks the challenge unusable instead of failing the line; no digest is computed (M8, proposed; contingent on Q1, Q4) | RFC 7616 3.3 ¶18 to ¶19, ¶31, ¶36, ¶37 (primarysource); the computation sections of RFC 7616 are not read | `crates/httpkit/tests/roadmap_stubs.rs::auth_digest_parse` (stub) |
| [open] | `auth.401-challenge`: `Connection::respond` and `start_response` refuse a `401` that carries no `WWW-Authenticate` field (`SendError`), because the status requires one; any other status is unaffected. **A behaviour change for programs that send a bare `401` today** (M8, proposed; Q7) | RFC 9110 15.5.2 ¶1, 11.6.1 ¶3 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::auth_401_challenge` (stub) |
| [open] | `auth.secure-only`: the client side learns whether its transport is secure (the `Transport` of the server side, supplied at creation) and refuses to write `Authorization` or `Proxy-Authorization` on a `Plain` connection; on the server, a request head that carries `Authorization` on a `Plain` transport is reported to the program as such (a flag on the head). A change of the `ClientConnection` constructor or a new setter (M8, proposed; Q3) | RFC 9110 17.16.1 ¶2, 4.2.2 ¶6; RFC 7030 3.2.3 ¶2 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::auth_secure_only` (stub) |
| [open] | `field.retry-after`: parse `Retry-After` as `delay-seconds` (`1*DIGIT`, saturating, never overflowing, as `hdr.numerals` does) or as an `HTTP-date` through `parse_http_date`; any other value is an error; the result is a value the caller adds to its own clock, and the crate never waits (M8, proposed; Q2) | RFC 9110 10.2.3 ¶2 to ¶5 (primarysource); RFC 7030 4.2.3 ¶4 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::field_retry_after` (stub) |
| [open] | `field.media-type`: read a `Content-Type` value into `type`, `subtype` and parameters; type, subtype and parameter names are case-insensitive, parameter values are returned as written and their case is the caller's; a value that does not parse is an error; used to check `application/pkcs10` and read `smime-type` without every caller writing a parser (M8, proposed; optional, Q2) | RFC 9110 8.3.1 ¶2 to ¶4 (primarysource); RFC 7030 3.2.4 ¶4, 4.2.3 ¶2 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::field_media_type` (stub) |
| [open] | `est.http.exchange`: a test-only fixture proves the HTTP shape of EST over `conn` and `client`: `GET /.well-known/est/cacerts` and `GET /.well-known/est/arbitraryLabel1/cacerts` reach the program with their raw path; `POST .../simpleenroll` with `Content-Type: application/pkcs10` delivers its content as events and is answered `200` with `application/pkcs7-mime; smime-type=certs-only`; `204` carries no content; the client reads the same exchange back. No CSR or CMS is built: the bodies are opaque octets (M8, proposed) | RFC 7030 3.2.2 ¶1, ¶4 to ¶8, 4.1.2 ¶1, 4.1.3 ¶1, ¶2, 4.2 ¶1, 4.2.1 ¶3, 4.2.3 ¶1, ¶2, 4.5.2 ¶1 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::est_http_exchange` (stub) |
| [open] | `est.http.202-retry`: a `202` with `Retry-After` is read by the client and the same request is sent again on the same connection and on a new one; `conn` accepts the repeat as a new request (M8, proposed) | RFC 7030 4.2.3 ¶4, ¶5 (primarysource) | `crates/httpkit/tests/roadmap_stubs.rs::est_http_202_retry` (stub) |
| [open] | `est.http.401-retry`: a `POST` whose content the program has read to `End` is answered `401` with a challenge and the connection stays open; the client sends the request again with `Authorization` on the same connection; a `401` sent before the content is read closes the connection (the existing `conn.error-close` behaviour, now named by an EST test) (M8, proposed) | RFC 9110 15.5.2 ¶1, ¶2, 11.6.2 ¶1; RFC 7030 3.2.3 ¶3 (primarysource); derived property E21 | `crates/httpkit/tests/roadmap_stubs.rs::est_http_401_retry` (stub) |
| [open] | `est.http.cte-ignored`: a `Content-Transfer-Encoding: base64` field on a request or a response is an ordinary field and changes nothing about framing, in both engines; `Transfer-Encoding: base64` is `501` on the server and `UnsupportedTransferCoding` on the client (M8, proposed) | RFC 8951 3 ¶2; RFC 9112 6.1 ¶11, appendix B.5 ¶1 (primarysource); RFC 7030 errata 5904, 5926 (the verified errata that this row refuses to follow) | `crates/httpkit/tests/roadmap_stubs.rs::est_http_cte_ignored` (stub) |
| [open] | `est.http.peer`: the value given to `Connection::with_peer` is returned by `peer()` for every request on that connection and a second connection has its own; it is never read by httpkit (the doc test uses a stand-in for a TLS client-certificate identity) (M8, proposed) | RFC 7030 3.3.2 ¶1, ¶5, ¶6, 3.7 ¶1 (primarysource); `conn.tls.seam` | `crates/httpkit/tests/roadmap_stubs.rs::est_http_peer` (stub) |

The first eight rows are features; the last five are evidence rows over code that may already behave this way, and each
needs its "broken once" demonstration before it can be `[ok]` (`AGENTS.md`).

### 5.2 Not httpkit's: where it goes

| Item | RFC | Owner |
|---|---|---|
| Routing of `/.well-known/est[/label]/op`, the label-not-an-operation rule, serve with and without label, method and media type checks per operation | 7030 3.2.2 ¶1 to ¶8, 3.2.4 | EST adapter (`pkikit/est`, `estkit`) |
| Base64 body codec with whitespace tolerance; CTE ignored | 8951 3, 3.1 | codec: `enrollkit` (Python), a Rust codec (`pemkit` is the portfolio's name for the PEM/base64 job; whether it fits is its owner's) |
| PKCS #10 build and read, `challenge-password`, `ChangeSubjectName`, certs-only SignedData, CMC | 7030 4.2.1, 3.5 ¶5, 4.3; 9908 3.2 | `asn1core`, `signeddata`, `enrollkit`, `x509kit`, `berkit` |
| CSR attribute response encoding (`id-ExtensionReq`, key-type attributes) | 9908 3.2 | `enrollkit`, `asn1core` |
| TLS 1.2 or later, client certificate request and validation, SNI and trusted CA indication | 7030 3.3, 4.1.3 ¶6 (the extension text cites RFC 6066), 8996 1.1 | `tlskit`, `certpath` |
| The channel binding value: `tls-unique` (TLS 1.2), `tls-exporter` (RFC 9266 section 2) | 7030 3.5; 5929; 9266 | `tlskit` (its `ROADMAP.md` lists both as `[ok]`; not verified in code) |
| Linking identity and POP verification, the decision to require it | 7030 3.5 ¶1, 4.5.2 ¶7 | EST adapter + RA |
| Explicit and Implicit trust-anchor databases, server authorization, bootstrap by fingerprint | 7030 3.6, 4.1.1, 4.1.3 ¶5 to ¶7 | `estkit` + `certpath` |
| Who may be issued what, RA versus client, pending requests (`202` bookkeeping) | 7030 3.7, 4.2 ¶4, 4.2.3 ¶4 | RA (`pkikit/ra`) |
| Digest hash computation | 7616 | a crypto crate the owner admits (Q4) |
| `multipart/mixed` parser for `/serverkeygen` | 7030 4.4.2 | a MIME crate, if it is ever built (out of scope in pkikit's plan) |
| Following redirects and rebuilding the CSR | 7030 3.2.1 ¶3 | `estkit`, unless Q5 puts a helper in httpkit |
| The retry loop on `202` and `401`, logging, user input | 7030 4.2.3 ¶4, 3.2.3 ¶3 | `estkit` |

## 6. Where the pkikit plan and the RFCs disagree, or are out of date

Read: `D:\code\pkikit\PLAN.md`, written 2026-12-14. Nothing was edited there.

1. **Line 159, httpkit row**: the plan says a Rust enrollment server "would need request body events, methods beyond
   `GET` and `HEAD`, a request handler and a way to carry the peer certificate identity". In `conn` (not `Session`) the
   first, second and fourth already exist (`conn.api`, `conn.tls.seam`, `Connection::with_peer`); the third is the
   program's loop by design. The real gap is the authentication framework (section 4 here), `Retry-After`, and a
   redirect policy. Also "its client already sends `POST` with caller headers and content, without TLS" is correct; it
   also refuses `Host`, `Content-Length`, `Transfer-Encoding`, `TE`, `Upgrade` and a `Connection` other than `close`
   from the caller, which EST does not need to set.
2. **D4 (lines 172 to 174)** says what to do with a `tls-unique` value from a TLS 1.3 client "needs RFC 9908 and the EST
   errata read in full first". Both were read here. **They do not answer it**: RFC 9908 and RFC 8951 do not discuss
   channel binding, and none of RFC 7030's eight errata touches section 3.5. RFC 9266 section 1 does say `tls-unique`
   was never specified for TLS 1.3. The plan's own sentence "nothing read here says EST uses [`tls-exporter`]" is
   confirmed. A TLS 1.3 client has no `tls-unique` to send; what a server does with a `challengePassword` that is not
   a `tls-unique` of the current TLS 1.2 session is an unwritten rule.
3. **Line 109 to 111** says section 3.5 "requires" verifying when sent: correct (3.5 ¶1; 4.2 ¶3). The recommendation not to require linking is
   allowed ("The EST server MAY reject requests without tls-unique information as indicated by server policy", 3.5 ¶1),
   but a server that does not require it must **not** list `challengePassword` in `/csrattrs`, since 4.5.2 ¶7 makes
   listing it the signal that linking is required.
4. **Lines 94 and 114**: consistent with RFC 7030 (`/cacerts`, `/simpleenroll`, `/simplereenroll` are the only MUST
   operations, 3.2.2 ¶2 table). The plan does not mention that the server MUST serve with and without the CA label
   (3.2.2 ¶8) or that `/cacerts` and `/csrattrs` SHOULD NOT require client authentication (4.1.2 ¶2, 4.5 ¶2): add them to
   the `est` adapter's list.
5. **Line 94 cites RFC 7030, 8951, 9908** without noting that RFC 7030's TLS floor is now TLS 1.2 (RFC 8996), and that the
   `Content-Transfer-Encoding` text of RFC 7030 is dead (RFC 8951). Server and client code written from RFC 7030 alone
   will emit and require the wrong thing.
6. RFC 7030 cites obsolete documents (RFC 2616, 2617, 5785); read them as RFC 9110 and 9112, RFC 7617 and 7616, RFC 8615.

## 7. ACME, for contrast only (RFC 8555, current)

ACME is a different HTTP shape, which is why it does not change the table above: JSON messages over HTTPS, "Use of HTTPS is
REQUIRED" (6.1 ¶1), a signed request body with `Content-Type: application/jose+json` (6.2 ¶23), `POST-as-GET` (6.3), and a
`Replay-Nonce` response field on every successful `POST` (6.5 ¶2). A Rust ACME server would need request content events
and arbitrary response fields (both present in `conn`), plus a `Link`-style field handler it does not have; nothing on
the list in section 5.1 is ACME-specific, and no row is drafted for it. RFC 8555 cites RFC 7231 and RFC 2818, both
obsolete (`docs/rfc-map.md`).

## 8. Open questions for the owner

- **Q1. Does `PLAN.md`'s "No ... authentication schemes" change?** The draft `auth.*` rows (parse, Basic) exist only if the
  sentence is amended so that the crate parses `WWW-Authenticate` and `Authorization` and encodes Basic, while still
  never judging a credential. If not, EST over httpkit works today with opaque fields and the rows reduce to the
  `est.http.*` evidence rows plus `field.retry-after`.
- **Q2. Is a Rust EST client (`estkit`) or a Rust enrollment server planned within the horizon of this roadmap?** pkikit
  says "when a named Rust program needs it" (its D6). Without a consumer, every row in 5.1 stays a draft (the portfolio
  rule against shells nobody maintains).
- **Q3. API change for `auth.secure-only`.** `ClientConnection::new(ClientLimits)` has no transport; adding it breaks
  0.x callers (the DNS-over-HTTPS consumer among them). A setter, a new constructor, or leave it to the caller.
- **Q4. Digest.** RFC 7030 3.2.3 ¶2 says clients SHOULD support Basic and Digest. Parse-only in httpkit and compute in a
  crate with a hash, or Basic only. The unread sections of RFC 7616 (3.4 onward) must be read first.
- **Q5. Redirects.** A helper in httpkit that resolves `Location` against the request target and strips `Authorization`,
  `Host` and connection-specific fields as RFC 9110 15.4 ¶6 lists, or none (the client's "no redirect following" stays).
  Default recommendation: none; EST must open a new TLS connection for another origin anyway (7030 3.2.1 ¶3).
- **Q6. `Response::header` returns the first value only.** `WWW-Authenticate` may legitimately repeat (9110 11.6.1 ¶5), so
  the parser must take `headers`, not `header()`; whether to add a `header_all` is cosmetic.
- **Q7. Enforcing `401` needs a challenge** (`auth.401-challenge`) changes behaviour for existing programs. Alternative: a
  documented requirement instead of an error.
- **Q8. Base64 in a first-party, `std`-only crate.** `auth.basic` needs a 40-line RFC 4648 codec; `pemkit` has one. D9
  (dependency direction between sibling repositories) is the owner's: duplicate, or depend.
- **Q9. Naming and milestone.** `(M8, proposed)` and the ids `auth.*`, `field.*`, `est.http.*` are suggestions; the existing
  matrix ends at M7.
- **Q10. Section 3.2.3 says the server MUST NOT assume client support for Basic or Digest or cookies** (quoting RFC 5273). A
  server that offers HTTP authentication should therefore also accept TLS client authentication or certificate-less
  TLS; policy belongs in the adapter, but the owner should confirm that is acceptable to pkikit's requester model.

## 9. What was not read

- RFC 7030 appendix A (example messages), 3.1, 3.4, 4.4.1 internals beyond what is cited; RFC 7030 2.x overviews other
  than 2.2.3.
- RFC 7616 sections 3.4 onward and section 5; RFC 9110 11.7 (proxy authentication) and 15.5.16 text (`415`).
- RFC 5929 text (only `rfc_info`); RFC 8615 text (only `rfc_info`); RFC 5273 and RFC 5272 (CMC), cited by RFC 7030.
- `tlskit` code (only its `ROADMAP.md` rows); `pkikit` beyond `PLAN.md`.
- No test of httpkit was run; every "today" statement in section 3 is from reading source.
