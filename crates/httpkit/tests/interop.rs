//! Interoperation on 127.0.0.1 with independent HTTP implementations: their clients against
//! `conn::Connection` served here, and this crate's client against their servers. The peer programs
//! are in `tests/interop/`; each needs its runtime, so every test is `#[ignore]`d.
//!
//! Run one peer (or leave out the filter for all of them):
//!
//! ```text
//! cargo test -p httpkit --test interop -- --ignored --test-threads=1 python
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
//! | `go` | `go` |
//!
//! Nothing is downloaded and no host but loopback is contacted. A client program prints `ok NAME`
//! for each case that held, and the test names the cases it expects, so a program that does nothing
//! fails.
#![allow(missing_docs)]

mod interop {
    pub mod client;
    pub mod curl;
    pub mod peers;
    pub mod server;
}
