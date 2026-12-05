//! `httpkit-cli`: the tool around the sans-I/O [`httpkit`] core.
//!
//! This crate owns everything the core refuses to: sockets, files, clocks and threads. It offers
//! two commands, `httpkit serve` (a read-only static file server) and `httpkit check` (what would
//! the core answer to this raw request). The binary in `main.rs` only calls [`run`]; everything
//! else is a library so that it can be tested without spawning a process.
//!
//! Not for production use: see `README.md`.

pub mod args;
pub mod check;
pub mod provider;
pub mod server;
mod tap;

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

pub use args::{CheckArgs, Command, ServeArgs, UsageError, parse};
pub use provider::DirProvider;
pub use server::{ServeOptions, Server, StopHandle};

/// Runs the command line `args` (without the program name), reading standard input for
/// `check` when no file is named. Returns the exit status: 0 success, 1 refused or failed at
/// run time, 2 usage error.
pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_with(args, &mut io::stdin().lock(), out, err)
}

/// Like [`run`], with an explicit standard input.
pub fn run_with(
    args: &[String],
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match parse(args) {
        Err(e) => {
            let _ = writeln!(err, "{e}");
            2
        }
        Ok(Command::Help) => {
            let _ = out.write_all(args::HELP.as_bytes());
            0
        }
        Ok(Command::Version) => {
            let _ = writeln!(out, "httpkit {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Ok(Command::Check(c)) => run_check(&c, stdin, out, err),
        Ok(Command::Serve(s)) => run_serve(&s, out, err),
    }
}

fn read_input(file: Option<&Path>, stdin: &mut dyn Read) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    let limit = check::MAX_INPUT as u64 + 1;
    match file {
        Some(p) => File::open(p)?.take(limit).read_to_end(&mut data)?,
        None => stdin.take(limit).read_to_end(&mut data)?,
    };
    if data.len() > check::MAX_INPUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("input is larger than {} bytes", check::MAX_INPUT),
        ));
    }
    Ok(data)
}

fn run_check(c: &CheckArgs, stdin: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let data = match read_input(c.file.as_deref(), stdin) {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(err, "httpkit: cannot read input: {e}");
            return 2;
        }
    };
    match check::check_request(&data, c.head, out) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            let _ = writeln!(err, "httpkit: cannot write output: {e}");
            2
        }
    }
}

fn run_serve(s: &ServeArgs, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut opts = ServeOptions::new(s.dir.clone());
    opts.listen = s.listen;
    opts.max_connections = s.max_connections;
    opts.head_timeout = s.head_timeout;
    opts.idle_timeout = s.idle_timeout;
    opts.max_runtime = s.max_runtime;
    opts.quiet = s.quiet;
    let server = match Server::bind(opts) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "httpkit: cannot serve {}: {e}", s.dir.display());
            return 1;
        }
    };
    let addr = match server.local_addr() {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(err, "httpkit: {e}");
            return 1;
        }
    };
    if !addr.ip().is_loopback() {
        let _ = writeln!(
            err,
            "httpkit: warning: {addr} is not a loopback address; {} is readable by other machines",
            s.dir.display()
        );
    }
    let _ = writeln!(out, "listening on {addr}");
    let _ = out.flush();
    match server.run(err) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "httpkit: cannot write log: {e}");
            1
        }
    }
}
