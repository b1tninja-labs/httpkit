# Crate layout

A Cargo workspace. The root `Cargo.toml` holds shared package metadata and the lint table; each
member lives in `crates/<name>/` and inherits both with `workspace = true`. Add a crate by adding a
directory under `crates/`.

- Library code lives under `src/`; keep `lib.rs` to module declarations and re-exports.
- Integration tests live in `tests/` and use only the public API. Unit tests sit beside the code in
  `#[cfg(test)]` modules.
- `crates/httpkit/fuzz` holds the `cargo fuzz` targets. It is a workspace of its own, so that nightly and `libfuzzer-sys`
  stay out of the library's workspace, lock file and published crate; CI does not build it.
- Lints are configured in the manifest (`[lints]`), not with `#![...]` attributes scattered in files. The one exception
  is at the top of `crates/httpkit/src/lib.rs`: the lints against panicking constructs are denied there for the library
  outside tests, which the manifest table, covering every target, cannot say.
- `src/uri.rs` reads URI references and `http`(`s`) URIs and resolves them; `src/redirect.rs` decides what a `3xx`
  means for a client request. Both are sans-I/O and sit beside `client.rs`, which they use only through `RequestSpec` and
  `Response`.
- Library code does not index, slice, add without saying what happens on overflow, `unwrap`, `assert!` or call `drain`,
  `copy_from_slice` or `split_at`; `src/octets.rs` has the slice operations that cannot panic (`tests/lint.rs`).
- `src/redact.rs` decides what `Debug` shows of fields, targets and buffered octets. A type that holds any of them
  writes its `Debug` with it, not by `derive`; `tests/redact.rs` holds that.
- `src/message.rs` holds the byte classes of a message that the server parser, the client and the chunked decoder share
  (`tchar`, token, field-value text, with and without obs-text). It is private to the crate: a check of that kind is
  written there and called, not written again in `request.rs`, `client.rs` or `chunked.rs`.
