# The TLS seam: a proposal

Written 2026-12-15. **A proposal, not a decision and not built.** Nothing here changes `ROADMAP.md`; the draft rows in the
last section are for the owner to adopt, reword or drop. Row `conn.tls.seam` (`[ok]`) already says that the connection
feeds and drains plaintext only and reports `Transport`; `D13` in `ROADMAP.md` says "none in httpkit". This document asks
what is missing for two things that `conn.tls.seam` does not yet deliver in a form a handler can rely on:

1. a request handler learns **who the TLS peer proved to be** (the client certificate), and cannot be tricked into
   believing it on a plaintext connection;
2. a client can **present a client certificate**, and the response it reads is known to come over the channel it meant.

httpkit must not depend on `tlskit`, `x509kit`, `certpath` or `pemkit`. The proposal keeps that: every identity type
below is the program's, a type parameter or a plain value.

## What was verified, and what was not

Read in this session (files read in full or the named regions; line numbers are of the checkouts as of 2026-12-15).

| Claim | Where it was read |
|---|---|
| `Connection<P = ()>` keeps one `P` for its life, given to `Connection::with_peer(cfg, transport, peer)`, read back with `peer(&self) -> &P`; there is no `&mut` accessor and no setter | `crates/httpkit/src/conn.rs` (struct at "One server connection", `impl<P> Connection<P>`) |
| `Transport` is `#[non_exhaustive]` with two variants, `Plain` and `Secure`; the program says which, httpkit never checks; `RequestHead::transport` repeats it with every request | `conn.rs`, `Transport`, `RequestHead` |
| `Transport` decides two things only: the scheme an absolute-form target must carry (`http://` or `https://`) and whether a first octet of 22 (a ClientHello) is refused as `TlsOnPlainPort`; nothing else reads `peer` | `conn.rs`, `Connection::feed`, `poll_event`; `tests/conn_api.rs::conn_tls_seam_*` |
| `RequestHead`, `ConnConfig`, `ConnLimits`, `Event`, `Failure`, `SendError`, `Transport`, `RequestContent` are `#[non_exhaustive]`; `Response` has private fields | `conn.rs` |
| `request::Method` (`Get`, `Head`), `Version`, `Host`, `Request`, `Authority`, `ParseError`, `request::Limits`, `session::Config`, `client::ClientLimits`, `client::RequestSpec`, `client::Response` are **not** `#[non_exhaustive]` (the structs have all-public fields) | `request.rs`, `session.rs`, `client.rs` |
| `conn` does not use `Method`: the method is the received token as a `String`, so "Get and Head only" is a fact about `Session`, not about `conn` | `conn.rs`, `RequestHead::method` |
| The client opens no socket (no `TcpStream`, no `std::net` in `client.rs`). `ClientConnection` is sans-I/O (`send_request`, `poll_transmit`, `feed`, `finish`, `abort`, `poll_response`); `exchange` and `exchange_with` are generic over `S: Read + Write + ?Sized`. So a TLS stream is already allowed | `client.rs`, module documentation and the signatures of `exchange`, `exchange_with` |
| `client::RequestSpec` carries `host` as text; nothing ties it to the name the TLS layer verified | `client.rs` |
| `crates/httpkit/Cargo.toml` has no `[dependencies]` | `Cargo.toml` |
| tlskit is sans-I/O: the caller feeds received octets (`handle_input`) and takes octets to send (`take_output`), polls `poll_event`; application data comes out as `Event::ApplicationData(Vec<u8>)` and goes in with `send_application_data`; a write of at most 2^14 octets is one record | `D:\code\tlskit\docs\usage.md` sections 1 and 4; `src/tls.rs` (`Client`, `Event`) |
| tlskit exposes **no** `std::io::Read` or `Write` implementation on any TLS type (grep of `src`, `tlskit-io/src`, `tlskit-cli/src`). `tlskit-io::tcp::TcpDriver` is a blocking driver with its own `handshake`, `send`, `recv`, `next_event`, `close`, which is not the trait pair `client::exchange` wants | grep; `tlskit-io/src/tcp.rs` |
| `tlskit-io::engine::StreamEngine` is implemented for `tls::Client`, `tls13::Client`, `tls12::Client`, `tls13_server::Server`, `tls12_server::Server`; **not** for the facade `tls::Server` | `tlskit-io/src/engine.rs` |
| Client side: `tls::Client::set_client_credentials(Vec<ClientCredential>)`; a `ClientCredential` is an opaque DER chain plus a `ClientSigner`; with none that fits, the default answers the server's request with an empty Certificate (`CertificateRequestPolicy::SendEmptyCertificate`) | `src/tls.rs` line ~2240; `src/auth.rs`; `docs/notes/clientauth.md` |
| Server side: the engine asks the caller's `Authenticator::authenticate_client(&ClientAuth)` for a verdict, with the chain as opaque DER (leaf first), the scheme, the signed content and the signature; the caller must verify the signature; the default rejects with `bad_certificate`. `ClientAuthMode::Required` or `Optional` says what an empty Certificate means | `src/auth.rs` |
| Server side, after the handshake: `tls13_server::ServerHandshake::client_certificates() -> &[Vec<u8>]` and `client_authenticated() -> bool` (true only once the Finished that closes the answer verified), and the same two on `tls12_server::ServerHandshake`; reachable through `Server::handshake()` of each engine | `src/tls13_server.rs` (~1296, ~1304); `src/tls12_server.rs` (~709, ~723, `handshake()` ~1985) |
| **The facade `tls::Server` does not expose the client's chain.** It has `version`, `cipher_suite`, `server_name`, `is_established`, `is_closed` and nothing for client certificates; its `state` is private. A program that wants the chain must use `tls13_server::Server` and `tls12_server::Server` directly (and then does the version choice itself), or record the chain inside its own `Authenticator` | `src/tls.rs`, `impl Server` (~3000 to ~3280) |
| Exporter and channel bindings are **client-side only** in the facade: `tls::Client::export_keying_material`, `tls_exporter_channel_binding` (RFC 9266), `tls_server_end_point(CertSignatureHash)` (RFC 5929). On the server: `tls13_server::ServerHandshake::secrets().exporter_secret()` exists, and `tlskit::exporter::Tls13Exporter::<H>::new(secret)` builds an exporter from it (the program must pick `H` from the suite). For TLS 1.2, `tls12_server.rs` has no exporter or main-secret accessor (grep of `master_secret`, `export`: only `extended_master_secret()`); `Tls12Exporter::new` wants a master secret and both randoms, which that engine does not hand out | `src/tls.rs`; `src/exporter.rs`; `src/tls13_server.rs` `ServerSecrets`; grep of `src/tls12_server.rs` |
| tlskit's own status for the server roles: "test peers only", "not hardened for internet exposure", decision D3 held by the owner of tlskit | `D:\code\tlskit\PLAN.md` (status line and scope), `src/tls.rs` doc of `Server` |
| The core parses no X.509 (D8). A certificate summary (subject as RFC 4514 text, SAN dNSName and iPAddress, SHA-256 of the certificate and of the SPKI) is `tlskit-pki::summary::summarize(der)` over `x509kit`; a service-identity matcher is `certpath::hostname` (`Reference`, `verify`); path validation is `certpath::validate` | `tlskit-pki/src/summary.rs`; `certpath/src/hostname.rs`; `certpath/README.md` |

RFC statements, read through `rfc_read` in this session (the text read, not memory):

| Source | What it says that this proposal relies on |
|---|---|
| RFC 9112 9.7 paragraphs 1, 2 | HTTP/TLS is HTTP over a TLS-secured connection; all HTTP data is sent as TLS application data; "otherwise treated like a normal connection" |
| RFC 9112 9.8 paragraphs 1, 3, 6, 8, 10 | a valid closure alert assures no further data; TLS is not aware of HTTP framing; a response with neither chunked nor `Content-Length` is complete only after a valid closure alert; clients MUST send a closure alert before closing; servers MUST attempt to initiate an exchange of closure alerts |
| RFC 9110 7.4 paragraphs 2, 3, 4 | an `https` request MUST be rejected unless received over a connection secured via a certificate valid for that target URI's origin (unless from a trusted gateway); a `Host` that differs from the connection's host or port may be an attack; `421` is the status |
| RFC 9110 4.3.4 paragraphs 1, 2, 5, 6 | a client MUST verify the service identity against the URI's origin; ignoring it leaves the connection open to active attack; automated clients SHOULD terminate on a mismatch and MUST log |
| RFC 9846 7.5 paragraphs 3 to 5 | TLS 1.3 exporter formula; `exporter_secret` is the one to use unless an application says otherwise; no context equals an empty context |
| RFC 9266 2 paragraphs 1 to 3 | `tls-exporter` channel binding: label `EXPORTER-Channel-Binding`, zero-length context, 32 bytes; defined only where master secrets are unique (TLS 1.2 with RFC 7627, always TLS 1.3). The text cites RFC 8446, which RFC 9846 obsoletes; the exporter itself is RFC 9846 7.5 |
| RFC 5929 4.1 | `tls-server-end-point` is a hash of the server's certificate as sent; the hash depends on the certificate's signature algorithm. It identifies the **server**, so it is not what a server uses to bind a client |
| RFC 8470 5.1 paragraphs 1, 6, 9 | `Early-Data: 1` marks a request sent in TLS early data on a previous hop; such a request that cannot be processed safely MUST be rejected with `425` |

Not checked (stated so nobody assumes otherwise):

- Nothing was compiled or run in this session, in either repository. No throwaway experiment was needed: every question
  below was settled by reading source.
- Whether tlskit's server interoperates with any third-party client or server: tlskit's own plan says it has none run
  against it, and none was run here.
- `tlskit-io::tcp` was read for its public surface only, not its internals.
- `extras/certpath-tlskit`, `pemkit` and `cryptokit` were not read. Only their existence and role (from `certpath/README.md`
  and `AGENTS.md` of tlskit) were taken.
- RFC 9113 9.2.3 (a search snippet suggests HTTP/2 prohibits post-handshake authentication) was **not read**; nothing here
  depends on it, and no claim about HTTP/1.1 and post-handshake authentication is made from it.
- RFC 9110 17 (message routing security considerations) was named by 7.4 paragraph 2 and was not read.
- RFC 8446 versus RFC 9846 differences beyond 7.5 were not compared.
- Whether `projecthub sync --check` accepts the draft rows below: they are in this file, not in `ROADMAP.md`, so it was not
  run.

## 1. What `Connection<P>` already offers, and whether it is enough

It offers three things: `transport()`, `RequestHead::transport` on every request, and one value `P` fixed at creation and
returned by reference. For the case the repository has in mind (a TLS 1.3 or 1.2 handshake, a client certificate asked
for in the handshake, then HTTP) **that is enough to carry an identity to a handler**, with these exceptions:

| Gap | Why it matters | Smallest additive fix |
|---|---|---|
| **A. Nothing ties `P` to `Secure`.** `Connection::with_peer(cfg, Transport::Plain, identity)` compiles and `peer()` returns the identity on a plaintext connection. A handler written `if let Some(id) = conn.peer()` trusts it. | The one security-relevant mistake the type allows. See failure mode F1. | A method that refuses to say: `Connection::secure_peer(&self) -> Option<&P>`, `Some` only when `transport() == Transport::Secure`. Additive; the existing `peer()` stays, documented as "what was given, without a promise". |
| **B. `P` is fixed at creation.** The handshake must be complete before the `Connection` exists. Works for a handshake-time client certificate. Does **not** work for a certificate the server asks for later in TLS 1.3 (tlskit has `request_client_authentication`, a post-handshake mechanism), where the identity appears or changes between requests. | Pipelined or later requests would be answered under a stale identity. | Either forbid it in the glue (do not call `request_client_authentication` on a connection that serves HTTP; **recommended**), or add `Connection::peer_mut(&mut self) -> &mut P` so the program can update it between requests. The identity then applies from the next request head, and a head already delivered keeps what it had (see row `tls.peer-mut`). |
| **C. No per-request identity on `RequestHead`.** `RequestHead` is `#[non_exhaustive]`, but a generic `P` cannot be added to it without changing its type (a breaking change). | A handler gets `(head, conn.peer())` and must pair them itself. | None needed: the program already holds both in one loop (`poll_event` yields the head while `conn` is borrowed; copy what is needed, then call `peer()`). Do not add a field. |
| **D. The Host is not compared with the TLS name.** `RequestHead::authority` is the effective authority (from an absolute-form target, else `Host`). Nothing compares it with the SNI the client sent or the name the certificate was selected for. | F2. RFC 9110 7.4 paragraph 2. | A helper on `RequestHead` that answers "is the effective host this name": see row `tls.host-name`. The decision (`421`) stays the program's. |
| **E. No exporter or channel binding value.** | A handler that wants to bind an application token to the channel needs the value. | None in httpkit: the value is secret-derived, 32 octets, per connection, and belongs in `P` (section 3). |

Conclusion: `Connection<P>` is the right shape. The seam needs one accessor (A), one helper (D), and a decision on B
(prefer to forbid post-handshake client authentication on HTTP connections rather than to build for it).

### Why not put the identity into `Transport`

`Transport` is `#[non_exhaustive]`, so a variant such as `Secure { authenticated: bool }` is *technically* additive, but
it is `Copy + PartialEq + Eq` today, is compared with `==` in the crate's tests, and in the doc test of `conn.rs`. A
variant that carries data changes `Copy` and `Eq` for every user. Keep `Transport` a plain label and the identity in `P`.

## 2. The client: does it need a transport abstraction?

**No.** Checked: `client.rs` opens no socket. Its two ways in are

- the sans-I/O calls (`send_request`, `poll_transmit`, `feed`, `finish`, `abort`, `poll_response`), where "TLS is whatever
  the caller wraps around them" (its own module documentation); and
- `exchange` and `exchange_with`, generic over `S: Read + Write + ?Sized`.

So a TLS stream is allowed today, with no change, in two ways. What is missing is not in httpkit but in tlskit: it has no
`Read + Write` adapter (verified above), so a program that wants `exchange` over TLS writes a small wrapper around a
`tls::Client` and a `TcpStream` (the loop in `tlskit/docs/usage.md` section 1: write `take_output`, read, `handle_input`,
turn `Event::ApplicationData` into bytes for `Read`). The program must make that wrapper obey the rules the client
documents for TLS (README: "the stream must report an incomplete close as an error and not as end of file"; RFC 9112 9.8
paragraph 6):

- end of stream after a valid `close_notify` is `Ok(0)`;
- `Event::TruncatedClose` (the socket ended without it) is `Err(UnexpectedEof)` or similar, never `Ok(0)`;
- a fatal alert is `Err`.

**The smallest additive change, if the owner wants one: none in code.** Add a documented `Read + Write` over-TLS example
as a doc test (with a stand-in engine, like the one in `conn.rs`'s `# TLS` section), so the rule above is checked by the
build. Nothing can be added to `RequestSpec` (all-public fields, not `#[non_exhaustive]`, `Copy`: a new field breaks every
struct literal) or to `ClientLimits` (same). If a "this connection is TLS" flag is wanted on `ClientConnection`, it must be a
**method** on the existing opaque struct (`ClientConnection` has private fields), for example
`ClientConnection::with_transport(Transport)`-style construction added beside `new`, never a changed `new`. Whether it is
wanted is the owner's call (section 8, O3): the only thing it would change is a refusal of `Upgrade`-like surprises and
the `Host` check below, and neither needs the flag.

### What the client certificate needs

Presenting it is entirely inside tlskit: `tls::Client::set_client_credentials(vec![ClientCredential { chain, signer, .. }])`
before the first server octets are fed, and the engine answers the server's request. httpkit sees nothing; the request
bytes are identical. A client that needs to **know** the server asked, and which certificate answered, takes that from
the engine (`client_signature_scheme()` exists; the chain it sent is the program's own).

### The `Host` the client sends against the name it verified

`RequestSpec::host` is free text. The client documents that it writes `Host` first and nothing more. RFC 9110 4.3.4 says
the client MUST verify the service identity for the URI's origin. If a program connects to name A (SNI, verification)
and the spec says `host: "B"`, the response is attributed to B with A's certificate: F3. Smallest additive options, in
increasing order of change:

1. documentation and a glue test only (recommended for 0.x);
2. a free function in `client`: `pub fn host_names(spec: &RequestSpec<'_>, verified: &str) -> bool` (case-insensitive name
   compare, port ignored or compared by the caller): a pure check the program calls before `send_request`;
3. a method `ClientConnection::require_host(&mut self, name: &str)` that makes `send_request` fail with a new
   `ClientError` variant (`ClientError` is `#[non_exhaustive]`, so a variant is additive) when `spec.host` does not match.
   This is a behaviour added behind an opt-in call; the default stays as it is.

## 3. How channel-binding and exporter values reach a handler

The values and what they are (RFC text read, see above):

- `tls-exporter` (RFC 9266 2): the TLS exporter with label `EXPORTER-Channel-Binding`, an empty context, 32 octets. In TLS
  1.3 it is RFC 9846 7.5. Defined for TLS 1.2 only with the extended main secret.
- Any other exporter use: the program chooses a label and a context. RFC 9846 7.5 paragraph 5 asks that new uses supply a
  context in every computation, even an empty one.
- `tls-server-end-point` (RFC 5929 4.1) binds the **server's** certificate. It is for a *client* proving to a server that it
  talked to the right server; it says nothing about the client's identity. A server handler does not need it.

How they travel: **as part of `P`**, never as a new field of httpkit's types. Nothing in httpkit interprets them, nothing
logs them (the connection has no logging), and they are copied by the program, once, after the handshake:

```text
struct PeerInfo {                       // the program's type; httpkit never looks inside
    identity: Option<ClientIdentity>,   // from the Authenticator, only when Secure and client_authenticated()
    binding: Option<[u8; 32]>,          // tls-exporter, or None for a TLS 1.2 session without the extended main secret
    sni: Option<String>,                // what the client asked for; compared with the Host by the program
    alpn: Option<Vec<u8>>,
}
let conn = Connection::with_peer(cfg, Transport::Secure, PeerInfo { .. });
...
Event::Head(head) => { let who = conn.secure_peer(); let bind = who.and_then(|p| p.binding); ... }
```

Rules that follow from this and from what tlskit exposes:

1. **The binding exists only after the handshake.** Build `Connection` after the engine reports `HandshakeComplete`,
   then ask the engine. On the server with today's tlskit this means using `tls13_server::Server::handshake().secrets()
   .exporter_secret()` and `Tls13Exporter::<H>::new` (picking `H` from the suite), or waiting for tlskit to add a server
   exporter on the facade. A **TLS 1.2 server has no way today**: the engine gives no main secret or randoms. The proposal
   therefore says: a program that needs the binding on the server accepts TLS 1.3 only, until tlskit grows the accessor.
   This is tlskit's gap, recorded here, not httpkit's.
2. **A binding is a secret-derived value.** It must not be written into a response, a log, a `Debug` of `PeerInfo` or an
   error. `PeerInfo` should implement `Debug` by hand and show a length (the way tlskit's own `Debug` impls do).
3. **Compare in constant time** when the handler checks a client-supplied binding against it; httpkit supplies no
   comparison, so this is a documentation row for the glue.
4. **A handler that sees `secure_peer() == None` has no binding and no identity**, whatever a header says.
5. A binding is per connection. If the program pools or reuses `P` between two connections, the check is meaningless (F5).

## 4. Additive-only constraints

What can and cannot change in a 0.x-compatible release (as checked in section "What was verified"):

| Item | Can gain | Cannot |
|---|---|---|
| `conn::Connection<P>` (private fields) | methods (`secure_peer`, `peer_mut`), new constructors | change `new`, `with_peer`, the default `P = ()`, the signature of `peer` |
| `conn::{RequestHead, ConnConfig, ConnLimits, Event, Failure, SendError, Transport, RequestContent}` (`#[non_exhaustive]`) | fields, variants (downstream `match` already has a wildcard; downstream cannot build the structs) | remove or retype a field; add a generic parameter; lose `Copy` or `Eq` on `Transport` |
| `client::ClientError`, `client::ExchangeError` (`#[non_exhaustive]`) | variants | |
| `client::ClientConnection` (private fields) | methods | change `new` |
| `client::RequestSpec`, `client::ClientLimits`, `client::Response`, `request::Limits`, `session::Config` | nothing | **a field**: they are `pub` fields, not `#[non_exhaustive]`, and `Copy`; every downstream struct literal and every `..Default::default()`-free literal breaks. `Limits` and `Config` do not get a TLS field. |
| `request::Method` (`Get`, `Head`), `Version`, `Host` | nothing | **a variant**: exhaustive enums; adding one breaks downstream `match`. `Method` is used by `Session`, not by `conn`, so TLS needs no method. |
| `Transport` | a variant, in principle | do not: see section 1 |
| `httpkit`'s `[dependencies]` | nothing | any dependency: the crate has none and AGENTS.md requires saying why in the commit message for a new one; the seam needs none |

Every item in the draft rows is an added method, an added function or a documentation row; none is a field or variant on
an exhaustive type. `tests/lint.rs` forbids panicking constructs in `src/`; any addition must follow `octets.rs`.

## 5. Failure modes

Each has a draft row below with a test that must be seen to fail.

- **F1. A handler trusts a peer identity from a plaintext connection.** Causes: `with_peer(Plain, id)`; a program that builds
  one `P` type for both listeners and fills it with a default that looks like an identity (an empty subject, `"anonymous"`);
  or a program that reads an identity **from a header** (`X-Client-Cert`, `X-SSL-Client-DN`, `X-Forwarded-*`) because
  a proxy fronted it once. `RequestHead::headers` carries every field a client sent, lowercased, so a plaintext (or
  secure) client can send any such name. Mitigation: `secure_peer()` (A); `P` has no identity-shaped default (use
  `Option`); a documentation rule that the identity never comes from `RequestHead::headers`. RFC 9110 7.4 paragraph 3 is
  the same rule in the other direction: an `https` resource MUST be rejected unless it arrived secured; `conn` already
  enforces the scheme half for absolute-form targets, and **only** for them.
- **F2. Host or SNI mismatch.** The client asked the TLS layer for name A and sent `Host: B` (RFC 9110 7.4 paragraph 2: this
  "might indicate an attempt to bypass security filters, trick the server into delivering non-public content, or poison a
  cache"). On a server whose certificate selection or client-certificate policy depends on the name (virtual hosting, a
  per-name `CertificateRequest`), a request to B inherits A's identity policy. Mitigation: row `tls.host-name`, then the
  program answers `421` (RFC 9110 7.4 paragraph 4) or closes. tlskit has `server_name()` on the facade and on the
  handshake (`ServerHandshake::server_name`).
- **F3. The client sends `Host` B over a connection verified for A** (RFC 9110 4.3.4). Mitigation: section 2, option 1, 2
  or 3.
- **F4. Request smuggling across TLS records.** TLS record boundaries are not message boundaries (RFC 9112 9.8
  paragraph 3: TLS is not aware of HTTP framing). A program that feeds `Connection` one record's plaintext at a time, or
  that coalesces records, must get the same answer as one that feeds byte at a time. httpkit's parser is already tested at
  every split point (`hostile_shared_split.rs`, `conn_proto.rs`), which is the property needed, but it was **not** run
  against record-shaped chunking in this session. The new risk is in the glue: a glue that, on a decrypt failure or an
  alert, **drops the record and keeps feeding the rest** would hand the parser a stream with a hole. Mitigation: the glue
  stops feeding at the first engine error, calls `peer_closed()` or `abort`-equivalent, and never feeds plaintext after
  `Err`. A row exercises the property with record-sized (16384-octet) and one-octet feeds of the existing smuggling
  corpus through a stand-in engine.
- **F5. Truncation taken for completeness.** A close without `close_notify` must not complete a close-delimited response
  (client, RFC 9112 9.8 paragraph 6) nor a request body (server: `peer_closed()` with an incomplete request is
  `Failure::Incomplete`, `400`). The glue must tell the two closes apart; tlskit does (`Event::PeerClosed` versus
  `Event::TruncatedClose`). A client glue that maps `TruncatedClose` to `Ok(0)` turns a cut-off into a short, complete body.
- **F6. Identity outlives the connection, or is shared.** A `P` cloned from a pooled structure, a per-process cache keyed by
  peer address, a resumed TLS session whose client was authenticated in the original session. tlskit says a resumed
  handshake "does not call the Authenticator again" (usage.md, pinning section), so after resumption the identity must come
  from the **stored** session, never be assumed. Mitigation: build `P` per connection from `client_authenticated()` and the
  chain the engine reports for **this** connection; if the engine reports no chain (resumed) and the program's policy needs
  one, refuse. Whether tlskit's server resumption restores the chain was **not checked**.
- **F7. Early data.** If the server ever enables TLS 1.3 0-RTT (tlskit: opt-in, `PskConfig::early_data`), requests can be
  replayed. RFC 8470 5.1 paragraph 9: a request that cannot be safely processed MUST be rejected with `425`. httpkit has no
  notion of early data; the program must not feed early-data plaintext to a `Connection` that serves a method with side
  effects, or must add `Early-Data: 1` itself. The proposal is to leave 0-RTT off and say so in the glue documentation;
  a client certificate identity is also not established for early data (not checked in tlskit).
- **F8. Post-handshake authentication changes `P` mid-connection** (gap B). Mitigation: do not call
  `request_client_authentication` on connections that serve HTTP, or build row `tls.peer-mut`.
- **F9. `Optional` client authentication taken for `Required`.** `ClientAuthMode::Optional` accepts an empty Certificate; the
  connection then proceeds with **no** identity. The handler must see `identity: None`, not a missing check. In `P` this is
  `Option`, never a sentinel.
- **F10. A chain accepted is not an identity.** tlskit hands the chain to the caller's `Authenticator`; the default rejects.
  The program decides what makes a chain acceptable (path validation, pins, a CA set). httpkit cannot tell a pin from a path
  validation and should not. A handler that receives `Some(identity)` must receive it only from an `Authenticator` that
  verified the `CertificateVerify` signature (tlskit's usage guide: "an Authenticator that returns Accept without
  checking it has authenticated nothing").

## 6. The recommended minimal seam

Smallest set that closes gap A and makes the rest checkable, all additive:

1. **`Connection::secure_peer(&self) -> Option<&P>`**: `None` unless `transport() == Transport::Secure`. Document
   `peer()` as "what the program gave, with no promise about the transport".
2. **`RequestHead::host_is(&self, name: &str) -> bool`** (name as in `tls::Server::server_name()`): true when the
   effective authority exists, its host is a `Host::Name` and equals `name` ASCII-case-insensitively. False for an
   address literal or no authority. Port is not compared. Additive on a `#[non_exhaustive]` struct's `impl`.
3. **Documentation and one doc test** (no code outside `src/conn.rs`'s docs and `tests/`): extend the `# TLS` section in
   `conn.rs` with the loop that builds `P` after `HandshakeComplete`, fills `identity` only when the engine says
   `client_authenticated()`, and answers `421` when `!head.host_is(sni)`; add the same for the client: a `Read + Write`
   wrapper rule (incomplete close is an error).
4. **Nothing else.** In particular: no `tlskit` dependency, no feature flag, no `PeerInfo` type exported by httpkit (the
   program's `P` is its own), no new field on any struct that is not `#[non_exhaustive]`.

Optional, owner's call: `Connection::peer_mut` (only if post-handshake client authentication is wanted); an opt-in
`ClientConnection::require_host`; a sibling crate with the loop (D13's alternative).

## 7. What this does not do

- It does not make the server roles of tlskit safe. They are test peers by tlskit's own statement; an HTTPS server on the
  open network needs that decision (tlskit D3) first. This proposal is about how the pieces connect once someone has decided
  to use them.
- It does not validate a client certificate. That is `Authenticator` plus `certpath`, in the program.
- It does not define what a handler does with an identity (authorization): httpkit has no such concept.

## 8. Owner decisions

- **O1.** Adopt `secure_peer` (gap A) and `host_is` (gap D) into 0.2, or keep httpkit at "report the transport" and put both
  in a documentation page only. Recommended: adopt both; each is a few lines and each closes a failure mode that is otherwise
  a convention.
- **O2.** Post-handshake client authentication: forbid on HTTP connections (recommended; no code) or add `peer_mut` and rows.
- **O3.** Client `Host` binding: documentation only (recommended), a free function, or `ClientConnection::require_host`.
- **O4.** Where the glue lives. `D13` says nowhere in httpkit. Alternative: a sibling crate (`httpkit-tls`) that depends on
  both `httpkit` and `tlskit` and owns the loop, the `Read + Write` adapter and `PeerInfo`; it needs tlskit to settle D3 and to
  expose the client chain and a server-side exporter on its facade.
- **O5.** Whether to ask tlskit (a different repository, not touched here) for: the client chain and `client_authenticated()`
  on `tls::Server`; a server-side exporter on the facade including TLS 1.2; a `Read + Write` adapter or a `tlskit-io` stream
  type. Without them the glue must use the version-specific engines.
- **O6.** TLS 1.2 on the server side of an identity-bearing HTTP service: accept it, with no channel binding, or require TLS
  1.3.
- **O7.** The row ids, the milestone, and whether these rows belong in `ROADMAP.md` at all or in the sibling's.

## 9. Draft rows

In the grammar of the `ROADMAP.md` header: `Status | Obligation | Anchor | Test`, the row id leading the obligation, the
milestone closing it. Every row is `[open]`; the tests named do not exist; "broken once" says which change to the code must
make the test fail before the row can be closed. The milestone name `M8` is a placeholder (M7 is the migration).

| Status | Obligation | Anchor | Test |
|---|---|---|---|
| [open] | `tls.secure-peer`: `Connection::secure_peer()` returns the peer value only on a `Transport::Secure` connection and `None` on `Transport::Plain`, whatever was given to `with_peer`; `peer()` is unchanged (M8) | RFC 9110 7.4 paragraph 3 (primarysource); `crates/httpkit/src/conn.rs` | `crates/httpkit/tests/conn_tls.rs::tls_secure_peer_is_none_on_a_plain_connection_even_with_a_peer_given`; `crates/httpkit/tests/conn_tls.rs::tls_secure_peer_is_some_on_a_secure_one` (broken once: return `Some` whatever the transport; return `None` always; compare against the wrong variant) |
| [open] | `tls.no-header-identity`: no identity is read from a request field by the crate, and the documentation says a program must not either; a request carrying `X-Client-Cert`, `X-SSL-Client-DN` or `X-Forwarded-Client-Cert` on a `Plain` connection yields `secure_peer() == None` and on a `Secure` connection one without a verified peer yields the program's `None` unchanged (M8) | RFC 9110 7.4 paragraphs 2, 3 (primarysource); F1 above | `crates/httpkit/tests/conn_tls.rs::tls_no_header_identity_a_forged_field_changes_neither_transport_nor_peer` (broken once: make `secure_peer` or `RequestHead::transport` consult a header named in the test) |
| [open] | `tls.host-name`: `RequestHead::host_is(name)` is true only when the effective authority is a `Host::Name` equal to `name` ASCII-case-insensitively; false for no authority (HTTP/1.0 without `Host`), an IPv4 or IPv6 literal, a name with a trailing dot against one without, a prefix, a suffix, and a name that differs only by a userinfo-looking prefix; with an absolute-form target the target's host is the one compared, not `Host` (M8) | RFC 9110 7.4 paragraphs 2, 4 (primarysource); RFC 9112 3.2.2 paragraph 8 (primarysource, as `msg.target.forms` reads it) | `crates/httpkit/tests/conn_tls.rs::tls_host_name_matches_only_the_effective_host`; `crates/httpkit/tests/conn_tls.rs::tls_host_name_an_absolute_form_target_wins_over_host`; `crates/httpkit/tests/conn_tls.rs::tls_host_name_literals_and_missing_authority_never_match` (broken once: compare the `Host` field only; compare case-sensitively; match by prefix) |
| [open] | `tls.misdirected`: the documented loop answers a `Secure` request whose host is not the SNI name with `421` and keeps the connection or closes as the program says; httpkit itself never answers `421` on its own (the fixed error set is unchanged: `resp.errors`) (M8) | RFC 9110 7.4 paragraph 4, 15.5.20 (15.5.20 not read: dagger) | `crates/httpkit/tests/conn_tls.rs::tls_misdirected_the_loop_in_the_documentation_answers_421_and_nothing_else_does` (broken once: remove the comparison from the doc-test loop) |
| [open] | `tls.binding-per-connection`: a value kept in `P` is per connection: two `Connection`s built from two stand-in engines with different exporter outputs return different values from `secure_peer()`, and neither value appears in any byte `poll_transmit` hands out, in `Debug` of the connection or in any `Failure`; a `Debug` of the test's `PeerInfo` shows a length only (M8) | RFC 9266 2 paragraphs 1 to 3 (primarysource); RFC 9846 7.5 paragraphs 3 to 5 (primarysource) | `crates/httpkit/tests/conn_tls.rs::tls_binding_each_connection_keeps_its_own_value`; `crates/httpkit/tests/conn_tls.rs::tls_binding_never_appears_in_output_debug_or_failures` (broken once: echo the value in a response; derive `Debug` on the peer type) |
| [open] | `tls.records-not-messages`: the smuggling corpus (`tests/hostile_shared_corpus`) fed through a stand-in TLS engine that delivers plaintext in chunks of 1, 7, 16384 and one whole buffer, with chunk edges at every offset of the sensitive positions, yields the same events and the same output as feeding it whole; and a glue that continues to feed after the engine's `Err` is shown by a test to be the failure (the test's own bad glue), so the documented glue stops at the first `Err` (M8) | RFC 9112 9.7 paragraph 2, 9.8 paragraph 3 (primarysource); `docs/evidence-conn.md` | `crates/httpkit/tests/conn_tls.rs::tls_records_chunking_does_not_change_any_verdict`; `crates/httpkit/tests/conn_tls.rs::tls_records_a_hole_in_the_plaintext_is_a_different_request_so_the_glue_stops_at_err` (broken once: make the stand-in engine drop one record and carry on; the first test must catch a parser that resets state at a feed boundary) |
| [open] | `tls.close-kinds`: on the server, a `peer_closed()` after a clean close and after a truncation are both an incomplete request when a request is partly read (`Failure::Incomplete`, 400, `CloseReason::IncompleteRequest`), and a complete request already answered is unaffected; on the client, `abort` after a truncation never completes a close-delimited body and `finish` after a valid closure alert does, with the `Read + Write` wrapper of the documentation mapping `Event::TruncatedClose` to an error and not to end of file (M8) | RFC 9112 9.8 paragraphs 1, 3, 6, 8, 10 (primarysource); `crates/httpkit/tests/client.rs::abort_never_completes_a_body_and_says_how_far_it_got` | `crates/httpkit/tests/conn_tls.rs::tls_close_kinds_server_a_cut_request_is_incomplete_either_way`; `crates/httpkit/tests/client_tls.rs::tls_close_kinds_a_truncation_is_an_error_and_a_closure_alert_ends_a_close_delimited_body` (broken once: map the truncation to `Ok(0)` in the stand-in stream; the second test must then see a short body taken as complete) |
| [open] | `tls.client-stream`: `client::exchange` over a `Read + Write` stand-in TLS stream completes a request and a chunked response, returns the connection reusable, and returns an `ExchangeError::Io` when the stand-in reports a truncation; the documentation example shows the wrapper (M8) | RFC 9112 9.7 paragraph 2, 9.8 paragraph 6 (primarysource); `crates/httpkit/src/client.rs` module documentation | `crates/httpkit/tests/client_tls.rs::tls_client_stream_a_request_and_a_chunked_response_over_a_stand_in_engine`; `crates/httpkit/tests/client_tls.rs::tls_client_stream_a_truncation_is_an_io_error` (broken once: make the stand-in return `Ok(0)` on truncation) |
| [open] | `tls.client-host` (owner decision O3): the client's `Host` is checked against the name the TLS layer verified, by the free function `client::host_names(spec, verified)` (or `ClientConnection::require_host`): a different name, a different case of the same name, a name with a trailing dot, an address literal against a name and a port that is not the verified one are each reported, and the default behaviour of `send_request` is unchanged when the check is not asked for (M8) | RFC 9110 4.3.4 paragraphs 1, 2, 6 (primarysource); F3 above | `crates/httpkit/tests/client_tls.rs::tls_client_host_a_name_other_than_the_verified_one_is_refused`; `crates/httpkit/tests/client_tls.rs::tls_client_host_without_the_check_nothing_changes` (broken once: compare with `starts_with`; make the check on by default and watch the second test fail) |
| [open] | `tls.client-cert-opaque`: presenting a client certificate changes no octet of the request httpkit writes: the bytes `poll_transmit` hands out for one `RequestSpec` are identical whether or not the stand-in engine "presented a certificate"; `RequestSpec` and `ClientLimits` gain no field (M8) | `crates/httpkit/src/client.rs`; section 4 of this document | `crates/httpkit/tests/client_tls.rs::tls_client_cert_opaque_the_request_bytes_do_not_depend_on_the_engine`; `crates/httpkit/tests/lint.rs` (an API-shape check that the two structs keep their fields; broken once: add a field) |
| [open] | `tls.peer-mut` (only if owner decision O2 chooses it): `Connection::peer_mut()` changes what `secure_peer()` returns from the next request head on; a head already delivered keeps the value it was delivered with in the program's copy, and a pipelined second request is not given the new value before its own head is delivered; on `Plain`, `secure_peer()` stays `None` after `peer_mut` (M8) | RFC 9112 9.2 paragraph 1 on request order (primarysource, as the client reads it); F8 above | `crates/httpkit/tests/conn_tls.rs::tls_peer_mut_applies_from_the_next_head`; `crates/httpkit/tests/conn_tls.rs::tls_peer_mut_is_still_none_on_plain` (broken once: let `secure_peer` ignore the transport after a `peer_mut`) |
| [open] | `tls.early-data`: the documented glue never feeds TLS early data to a `Connection` unless the program has chosen to, and a stand-in that offers early data is shown to produce a request that the loop answers `425` when it is not a safe method (the `Early-Data: 1` field is the program's); httpkit gains no early-data API (M8) | RFC 8470 5.1 paragraphs 1, 6, 9 (primarysource); F7 above | `crates/httpkit/tests/conn_tls.rs::tls_early_data_an_unsafe_method_in_early_data_is_425_in_the_documented_loop` (broken once: drop the check from the doc-test loop) |
| [open] | `tls.dependency-free`: `crates/httpkit/Cargo.toml` still has no `[dependencies]` and no `[dev-dependencies]` entry naming `tlskit`, `x509kit`, `pemkit`, `certpath` or `cryptokit`; the stand-in engines of the tests are written in the tests (M8) | `AGENTS.md` ("Do not add a dependency without saying why"); `D13` | `crates/httpkit/tests/lint.rs::tls_dependency_free_the_manifest_names_no_sibling` (broken once: add a dependency line) |
| [open] | `tls.glue-owner` (owner decisions O4, O5): a decision recorded in `ROADMAP.md` whether the loop lives in the program, in a sibling `httpkit-tls`, or in tlskit's own member crates, together with the three requests to tlskit that O5 lists; `D13` is rewritten to say which (M8) | `ROADMAP.md` D13; `D:\code\tlskit\ROADMAP.md` D3 (not read in this session) | none: a decision row; closed by the edit to `D13`, not by a test |
