//! Hand-rolled argument parsing. No dependencies, so every rule is visible here.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

/// The usage text printed by `--help`.
pub const HELP: &str = "\
httpkit: serve a directory read-only over HTTP/1.1, or check how a raw request would be answered

USAGE:
    httpkit serve <DIR> [--listen ADDR:PORT] [--max-connections N] [--head-timeout SECS]
                        [--idle-timeout SECS] [--max-seconds N] [--quiet]
    httpkit check [FILE] [--head]
    httpkit --help | --version

serve:
    Serves the regular files below DIR with GET, HEAD and a single byte range, over plain
    HTTP/1.1 (no TLS). No directory listing, no index file, no request bodies.
    --listen ADDR:PORT    address to bind (default 127.0.0.1:8080). Anything but a loopback
                          address exposes DIR to other machines and must be asked for
                          explicitly with this flag; port 0 picks a free port.
    --max-connections N   most simultaneous connections (default 64); one more is closed at once
    --head-timeout SECS   a request head not complete this long after its first byte is answered
                          408 and the connection closes (default 10)
    --idle-timeout SECS   a keep-alive connection silent this long is closed without a response
                          (default 30); also the limit for one blocked write
    --max-seconds N       stop serving after N seconds (for tests and demos)
    --quiet               no per-request log lines on stderr
    Closing is staged: the write side is shut down, then input is dropped for up to half a second.
    Prints `listening on ADDR` on stdout once bound. One log line per request on stderr: peer,
    method, target, status.

check:
    Reads a raw HTTP request (bytes, CRLF included) from FILE or standard input (also `-`),
    feeds it to a fresh httpkit session and prints the status line and whether the connection
    would be closed. Exit 0 if the first response is 2xx, 1 if refused or if the request is
    incomplete, 2 if the input cannot be read. The session answers from a tiny in-memory
    store: /hello.txt (13 bytes), /empty.txt (0 bytes), /boot/data.bin (1000 bytes).
    --head                also print the full response head

Exit status: 0 success, 1 refused or failed at run time, 2 usage error.
";

/// A usage error: a one-line message, exit status 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// Options of `httpkit serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeArgs {
    /// The directory to serve.
    pub dir: PathBuf,
    /// The address to bind.
    pub listen: SocketAddr,
    /// Most simultaneous connections.
    pub max_connections: usize,
    /// Time allowed for a request head to arrive once its first byte has.
    pub head_timeout: Duration,
    /// Time a keep-alive connection may stay silent.
    pub idle_timeout: Duration,
    /// Stop after this long.
    pub max_runtime: Option<Duration>,
    /// Suppress per-request log lines.
    pub quiet: bool,
}

/// Options of `httpkit check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckArgs {
    /// The file to read; `None` (or `-`) is standard input.
    pub file: Option<PathBuf>,
    /// Print the full response head.
    pub head: bool,
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `--help`.
    Help,
    /// `--version`.
    Version,
    /// `serve`.
    Serve(ServeArgs),
    /// `check`.
    Check(CheckArgs),
}

/// The default listen address.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

fn usage<T>(msg: impl Into<String>) -> Result<T, UsageError> {
    Err(UsageError(format!("httpkit: {}", msg.into())))
}

fn seconds(flag: &str, value: &str) -> Result<Duration, UsageError> {
    match value.parse::<f64>() {
        Ok(s) if s.is_finite() && s > 0.0 && s <= 1_000_000.0 => Ok(Duration::from_secs_f64(s)),
        _ => usage(format!(
            "invalid value '{value}' for {flag} (want seconds above 0, at most 1000000)"
        )),
    }
}

/// Splits `--flag=value` into its parts; other arguments come back unchanged.
fn split_eq(arg: &str) -> (&str, Option<&str>) {
    if arg.starts_with("--") {
        if let Some((f, v)) = arg.split_once('=') {
            return (f, Some(v));
        }
    }
    (arg, None)
}

/// Parses the arguments after the program name.
///
/// # Errors
///
/// A [`UsageError`] naming the first problem: unknown command or option, missing or malformed
/// value, missing or extra positional argument.
pub fn parse(args: &[String]) -> Result<Command, UsageError> {
    let mut it = args.iter().map(String::as_str);
    let Some(first) = it.next() else {
        return usage("missing command (try --help)");
    };
    match first {
        "-h" | "--help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        _ => {}
    }
    let rest: Vec<&str> = it.collect();
    if rest
        .iter()
        .take_while(|a| **a != "--")
        .any(|a| matches!(*a, "-h" | "--help"))
    {
        return Ok(Command::Help);
    }
    match first {
        "serve" => parse_serve(&rest),
        "check" => parse_check(&rest),
        other if other.starts_with('-') => usage(format!("unknown option '{other}'")),
        other => usage(format!("unknown command '{other}' (try --help)")),
    }
}

fn parse_serve(rest: &[&str]) -> Result<Command, UsageError> {
    let mut dir: Option<PathBuf> = None;
    let mut out = ServeArgs {
        dir: PathBuf::new(),
        listen: DEFAULT_LISTEN
            .parse()
            .map_err(|_| UsageError("httpkit: bad default address".into()))?,
        max_connections: 64,
        head_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_runtime: None,
        quiet: false,
    };
    let mut i = 0;
    let mut only_positional = false;
    while i < rest.len() {
        let arg = rest[i];
        i += 1;
        if only_positional || !arg.starts_with('-') || arg == "-" {
            if dir.replace(PathBuf::from(arg)).is_some() {
                return usage(format!("unexpected extra argument '{arg}'"));
            }
            continue;
        }
        if arg == "--" {
            only_positional = true;
            continue;
        }
        let (flag, inline) = split_eq(arg);
        let mut value = |name: &str| -> Result<String, UsageError> {
            if let Some(v) = inline {
                return Ok(v.to_owned());
            }
            let Some(v) = rest.get(i) else {
                return usage(format!("option '{name}' needs a value"));
            };
            i += 1;
            Ok((*v).to_owned())
        };
        match flag {
            "--listen" => {
                let v = value(flag)?;
                out.listen = v.parse().map_err(|_| {
                    UsageError(format!(
                        "httpkit: invalid value '{v}' for --listen (want ADDR:PORT, e.g. 127.0.0.1:8080)"
                    ))
                })?;
            }
            "--max-connections" => {
                let v = value(flag)?;
                out.max_connections = match v.parse::<usize>() {
                    Ok(n) if n >= 1 => n,
                    _ => {
                        return usage(format!(
                            "invalid value '{v}' for --max-connections (want 1 or more)"
                        ));
                    }
                };
            }
            "--head-timeout" => out.head_timeout = seconds(flag, &value(flag)?)?,
            "--idle-timeout" => out.idle_timeout = seconds(flag, &value(flag)?)?,
            "--max-seconds" => out.max_runtime = Some(seconds(flag, &value(flag)?)?),
            "--quiet" | "-q" if inline.is_none() => out.quiet = true,
            _ => return usage(format!("unknown option '{flag}'")),
        }
    }
    let Some(dir) = dir else {
        return usage("serve needs a directory: httpkit serve <DIR>");
    };
    out.dir = dir;
    Ok(Command::Serve(out))
}

fn parse_check(rest: &[&str]) -> Result<Command, UsageError> {
    let mut file: Option<PathBuf> = None;
    let mut head = false;
    let mut only_positional = false;
    for &arg in rest {
        if only_positional || !arg.starts_with('-') || arg == "-" {
            if arg != "-" && file.replace(PathBuf::from(arg)).is_some() {
                return usage(format!("unexpected extra argument '{arg}'"));
            }
        } else if arg == "--" {
            only_positional = true;
        } else if arg == "--head" {
            head = true;
        } else {
            return usage(format!("unknown option '{}'", split_eq(arg).0));
        }
    }
    Ok(Command::Check(CheckArgs { file, head }))
}
