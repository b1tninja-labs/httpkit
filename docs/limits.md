# Limits

Every size limit `httpkit` applies. A value **at** the limit is accepted and a value one over it is refused; nothing is
truncated. The tests are in `crates/httpkit/tests/hostile_shared_limits.rs`, which also fails when a field or a default
here does not match the code. One known exception to "at the limit is accepted" is noted under the first table.

## `Limits` (request heads: `parse_head` and `Session`)

| Field | Default | Meaning | Refusal, one over |
|---|---|---|---|
| `max_request_line` | 8192 | Longest request line in octets, without CRLF. It bounds the method and the target together. | 414, or 501 when the method alone is over |
| `max_header_line` | 8192 | Longest field line in octets, without CRLF. | 431 |
| `max_headers` | 64 | Most field lines in one head, `Host` included. | 431 |
| `max_head` | 16384 | Largest head in octets: request line, field lines and the final empty line. `Session::feed` holds at most one octet more than this. | 431 |

Known exception: `Session` answers 414 to a request line of exactly `max_request_line` octets when one `feed` ends between
its CR and its LF (`docs/evidence-hostile.md`, `hostile.differential`). `parse_head` accepts it.

## `ChunkedLimits` (`ChunkedDecoder`)

`Session` does not use the decoder yet: these apply to a caller that drives it.

| Field | Default | Meaning | Error, one over |
|---|---|---|---|
| `max_body` | 16777216 | Largest decoded body in octets, judged from each size line before its data. | `BodyTooLarge` |
| `max_size_line` | 1024 | Longest chunk-size line (digits and extensions) in octets, without CRLF. | `SizeLineTooLong` |
| `max_chunk_ext_total` | 4096 | Most extension octets in the whole body. | `ExtensionsTooLarge` |
| `max_trailer_total` | 8192 | Most octets of trailer field lines, their CRLFs included. | `TrailerTooLarge` |
| `max_trailer_fields` | 32 | Most trailer field lines. | `TrailerTooManyFields` |
| `max_chunk_overhead` | 262144 | Most octets in the body that are not chunk data. | `OverheadExceeded` |

## `ClientLimits` (`client::ClientConnection`)

Limits on what a server may send. At and one over are tested in `crates/httpkit/tests/hostile_client.rs`. None of
them limits time: see `client::exchange_with` and `ClientConnection::abort`.

| Field | Default | Meaning | Error, one over |
|---|---|---|---|
| `max_head` | 16384 | Largest response head in octets: status line, field lines and the final empty line. Each interim response is a head of its own. | `HeadTooLarge` |
| `max_fields` | 64 | Most field lines in one head. A folded continuation line is part of the field line above it; `max_head` bounds it. | `TooManyFields` |
| `max_body` | 65536 | Largest body in octets, however framed. A `Content-Length` over it is refused with the head. | `BodyTooLarge` |
| `max_interim` | 8 | Most `1xx` responses before the final one. | `TooManyInterim` |
| `max_size_line` | 1024 | Longest chunk-size line (digits and extensions) in octets, without CRLF. | `Chunked(SizeLineTooLong)` |
| `max_chunk_ext_total` | 4096 | Most extension octets in the whole body. | `Chunked(ExtensionsTooLarge)` |
| `max_trailer_total` | 8192 | Most octets of trailer field lines, their CRLFs included. | `Chunked(TrailerTooLarge)` |
| `max_trailer_fields` | 32 | Most trailer field lines. | `Chunked(TrailerTooManyFields)` |
| `max_chunk_overhead` | 262144 | Most octets in a chunked body that are not chunk data. | `Chunked(OverheadExceeded)` |

`client::exchange_to` takes a `u64` cap with the call, which takes the place of `max_body` for that exchange; at and one
over are tested in `crates/httpkit/tests/client_stream.rs`. The other limits hold, `max_chunk_overhead` over the whole
body: a large chunked download needs it raised. With 8 KiB chunks and plain size lines the default allows 32767 chunks,
268427264 octets (256 MiB less 8 KiB): each costs 8 framing octets and the end of the body 5. With one chunk more, all
256 MiB reach the sink and the exchange then fails. A server that writes extensions or leading zeros allows less
(`client_loopback_features.rs`, ignored by default).

A chunked body of very small chunks can reach `max_chunk_overhead` before `max_body`: one-octet chunks cost five framing
octets each, so the default 262144 allows about 52000 of them.

## Sandbox constants (`sanitize_path`)

Not configurable. A path over one of them is 400.

| Constant | Value | Meaning |
|---|---|---|
| `MAX_PATH_LEN` | 2048 | Longest raw (still encoded) path in octets. |
| `MAX_SEGMENTS` | 32 | Most path segments. |
| `MAX_SEGMENT_LEN` | 255 | Longest decoded segment in octets. |

## Numeral widths

| Numeral | Width | Past the width |
|---|---|---|
| `Content-Length` in a response | `u64` | over `ClientLimits::max_body`, so `BodyTooLarge` |
| `Content-Length` in a request | `u64` | a value over 64 bits is refused; by default any non-zero value is 400, under `BodyPolicy::Drain` it is bounded by `ChunkedLimits::max_body` |
| chunk size | `u64` | `ChunkSizeOverflow` |
| port in `Host` or in an absolute-form target | `u16`, at most five digits | `BadHost` (400) |
| range position and suffix length | `u64` | saturates: a first position is then unsatisfiable, a last position or suffix means the whole file |

## Response size

No response with a status of 400 or more is longer than 256 octets, `Date` included. A refusal takes at least one octet of
input, so an error response is never more than 256 times the request. A request gets at most one range: a `206` sends and
reads exactly that range, a `416` reads nothing, and a `Range` naming several is ignored (the file is sent once with 200).
