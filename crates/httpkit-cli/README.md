# httpkit-cli

The command-line front end of [`httpkit`](../httpkit), the sans-I/O HTTP/1.1 server core. The core owns no socket,
clock or file system; this crate owns all three. Std only, no dependencies, no `unsafe`, hand-rolled argument parsing.

**Not for production.** This is a debugging and demo tool: plain HTTP only (no TLS), blocking sockets with one thread
per connection, no access control, a `Date` header from the system clock but no `Server` header, no conditional requests, no compression, no
directory listing. Do not put it on the internet, and do not serve a directory that untrusted users can write to
(see "Containment"). `publish = false`; nothing here is on crates.io.

## Install

    cargo install --path crates/httpkit-cli      # installs the `httpkit` binary
    cargo run -p httpkit-cli -- --help           # or run it from the workspace

## Usage

```text
httpkit serve <DIR> [--listen ADDR:PORT] [--max-connections N] [--head-timeout SECS]
                    [--idle-timeout SECS] [--max-seconds N] [--quiet]
httpkit check [FILE] [--head]
httpkit --help | --version
```

Exit status: 0 success, 1 refused or failed at run time, 2 usage error (one line on stderr, nothing on stdout).

### serve

Serves the regular files below `DIR` read-only: `GET`, `HEAD`, a single byte range, keep-alive and pipelining, all
decided by `httpkit::Session`.

    $ httpkit serve ./site --max-seconds 60
    listening on 127.0.0.1:8080
    $ curl -i -r 0-4 http://127.0.0.1:8080/notes.txt

- The default address is `127.0.0.1:8080`. Anything that is not a loopback address must be asked for explicitly with
  `--listen` (for example `--listen 0.0.0.0:8080`), and then a warning is printed on stderr. `--listen 127.0.0.1:0`
  picks a free port; the line `listening on ADDR` on stdout always carries the real one.
- One thread per connection, at most `--max-connections` (default 64). A connection over the cap is closed
  immediately, unanswered.
- **Timeouts.** A request head not complete `--head-timeout` seconds (default 10) after its first byte is answered
  `408` and the connection closes. A keep-alive connection silent for `--idle-timeout` seconds (default 30) is closed
  without a response. The idle timeout is also the limit for one blocked write. Seconds may be fractional (`0.5`).
  The decisions are the library's (`Session::on_time`); this program supplies the clock.
- **Closing** is staged: the write side is shut down, then input is read and dropped until the peer closes, for at
  most half a second or 64 KiB. A connection that begins with a TLS handshake record is closed without a response.
- `--max-seconds N` stops the server after N seconds and closes open connections.
- One log line per request on stderr, unless `--quiet`: `peer method target status`. The target is percent-escaped and
  truncated; headers and payload are never logged. Requests the library refuses are logged too, with the status the
  library answered.
- No directory listing, no index file: a directory, `/` or a missing file is 404. There is no `Content-Type` table:
  every file is `application/octet-stream` (the library's default).

### check

Reads a raw HTTP request (bytes, CRLF included) from `FILE` or standard input and prints what the library would
answer, using a tiny in-memory store (`/hello.txt` 13 bytes, `/empty.txt` 0 bytes, `/boot/data.bin` 1000 bytes). It
exists to look at hostile or odd requests, request-smuggling shapes in particular.

    $ printf 'GET /hello.txt HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n' | httpkit check
    status: HTTP/1.1 400 Bad Request
    connection: close
    $ echo $?
    1

`--head` also prints the response head. Several pipelined requests give one block per response (nothing is answered
behind a refusal); the exit status follows the first response (0 for 2xx). An incomplete head prints `no response`
(a real server would keep waiting) and exits 1. Input is limited to 1 MiB.

## Containment

`DirProvider` implements the library's `FileProvider` and does the containment the library says a provider must:
the validated path segments are joined onto the canonicalised root, the result is canonicalised (resolving symlinks
and Windows junctions), must start with the canonical root and must be a regular file. A link that leaves the root, a
directory, a device or a missing file are all answered 404, so the response does not say which. A link that stays inside
the root is followed. A file that disappears is 404; a file that shrinks while it is sent makes the library abort the
connection rather than finish a short body (the open handle is kept, so a replaced name does not change what is being
sent).

Not closable with the standard library alone: between canonicalisation and open, someone with write access to the
served directory can swap a path component for a link. Serve a directory only you can write to.

## Limits

- Blocking I/O, thread per connection, no TLS (compose the core with a TLS library in your own program for that).
- A slow reader can hold a thread: each write may block for up to `--idle-timeout`, and a transfer has no total limit.
  A pipelined request whose head is partly buffered when a response ends is under the head timeout from that moment.
- Filenames containing a literal `%`, a `:`, trailing dots or spaces, or Windows device names cannot be served (the
  library's path sandbox refuses them).
- Request bodies are never read: a positive `Content-Length` is a 400 and closes the connection.

## Develop

From the workspace root:

    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
    cargo doc --no-deps

The tests bind `127.0.0.1:0` (no fixed port), use short timeouts, and create and remove their own directories below the
system temporary directory. The directory-link tests create a symlink (Unix) or a junction (Windows, through
`mklink /J`); if the platform refuses, they print `skipped` and pass.
