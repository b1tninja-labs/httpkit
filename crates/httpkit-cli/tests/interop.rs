//! Interoperation on 127.0.0.1 of independent HTTP clients with `httpkit serve`, the built binary,
//! and so with `Session` over a real directory. (The `httpkit` crate's `tests/interop.rs` covers
//! `conn` and the client.) The peer programs are in `tests/interop/`; each needs its runtime, so
//! every test is `#[ignore]`d.
//!
//! Run one peer (or leave out the filter for all of them):
//!
//! ```text
//! cargo test -p httpkit-cli --test interop -- --ignored --test-threads=1 python
//! ```
//!
//! | Filter | Needs on `PATH` |
//! |---|---|
//! | `curl` | `curl`, or the program named by `HTTPKIT_CURL` |
//! | `python` | `python`, or the program named by `HTTPKIT_PYTHON` |
//! | `node` | `node` |
//! | `java` | `java` 17 or later (single-file source launch) |
//! | `dotnet` | the .NET 10 SDK (file-based app, no packages) |
//! | `powershell` | Windows PowerShell 5.1 |
//! | `bits` | Windows PowerShell and the BITS service |
//!
//! Nothing is downloaded and no host but loopback is contacted. The served directory is made under
//! the system's temporary directory, with a marker file beside it that must never come back. A
//! client program is given the base URL and the fixture directory, and prints `ok NAME` for each
//! case that held; the test names the cases it expects, so a program that does nothing fails.
#![allow(missing_docs)]

mod interop {
    pub mod curl;
    pub mod fixture;
    pub mod peers;
}
