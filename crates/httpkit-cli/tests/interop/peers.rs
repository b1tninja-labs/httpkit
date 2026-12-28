//! Running the client programs.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::fixture::{Fixture, MARKER, Serve};

/// A command that uses no proxy and sends nothing home.
pub fn program(name: &str) -> Command {
    let mut command = Command::new(name);
    for proxy in ["http_proxy", "https_proxy", "all_proxy"] {
        command.env_remove(proxy);
        command.env_remove(proxy.to_uppercase());
    }
    command
        .env("NO_PROXY", "*")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE", "true")
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false")
        .stdin(Stdio::null());
    command
}

fn script(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/interop")
        .join(name)
}

fn powershell(name: &str) -> Command {
    let mut command = program("powershell");
    command.args(["-NoProfile", "-NonInteractive"]);
    command.args(["-ExecutionPolicy", "Bypass", "-File"]);
    command.arg(script(name));
    command
}

/// Runs a client program against `httpkit serve`. It must succeed, report `cases`, and never show
/// the marker. With `reused`, the server's first four log lines must name one connection.
fn their_client(mut command: Command, cases: &str, reused: bool) {
    let fixture = Fixture::new("client");
    let server = Serve::start(&fixture);
    let mut child = command
        .arg(&server.base)
        .arg(&fixture.dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the peer program did not start");
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out = thread::spawn(move || {
        let mut s = Vec::new();
        out.read_to_end(&mut s).map(|_| s)
    });
    let err = thread::spawn(move || {
        let mut s = Vec::new();
        err.read_to_end(&mut s).map(|_| s)
    });
    let end = Instant::now() + Duration::from_secs(300);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            panic!("the client program did not end");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let out = String::from_utf8_lossy(&out.join().unwrap().unwrap()).into_owned();
    let err = String::from_utf8_lossy(&err.join().unwrap().unwrap()).into_owned();
    println!("{out}{err}");
    let ok: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("ok ")).collect();
    let expected: Vec<&str> = cases.split_whitespace().collect();
    assert!(status.success(), "{status}\n{out}{err}");
    assert_eq!(ok, expected, "{out}{err}");
    assert!(!out.contains(MARKER) && !err.contains(MARKER));
    if reused {
        let log = server.log(4);
        let peers: Vec<&str> = log
            .iter()
            .filter_map(|l| l.split_whitespace().next())
            .collect();
        assert!(peers.iter().all(|p| *p == peers[0]), "{log:?}");
    }
}

/// What every full client program covers, in this order.
const CASES: &str = "get head nested not-found names range suffix open-range multi-range resume \
                     unsatisfiable if-none-match if-modified-since if-range preconditions options \
                     methods hostile still-serving";

#[test]
#[ignore = "needs python: cargo test --test interop -- --ignored python"]
fn python_client_against_serve() {
    let name = std::env::var("HTTPKIT_PYTHON").unwrap_or_else(|_| "python".into());
    let mut command = program(&name);
    command.arg(script("client.py"));
    their_client(command, CASES, true);
}

#[test]
#[ignore = "needs node: cargo test --test interop -- --ignored node"]
fn node_client_against_serve() {
    let mut command = program("node");
    command.arg(script("client.js"));
    their_client(command, &format!("{CASES} fetch"), true);
}

#[test]
#[ignore = "needs java 17+: cargo test --test interop -- --ignored java"]
fn java_client_against_serve() {
    let mut command = program("java");
    command.arg(script("Client.java"));
    their_client(command, CASES, true);
}

#[test]
#[ignore = "needs the .NET 10 SDK: cargo test --test interop -- --ignored dotnet"]
fn dotnet_client_against_serve() {
    let mut command = program("dotnet");
    command.arg("run").arg(script("peer.cs")).arg("--");
    their_client(command, CASES, true);
}

#[test]
#[ignore = "needs Windows PowerShell: cargo test --test interop -- --ignored powershell"]
fn powershell_client_against_serve() {
    their_client(powershell("client.ps1"), CASES, true);
}

#[test]
#[ignore = "needs BITS: cargo test --test interop -- --ignored bits"]
fn bits_client_against_serve() {
    their_client(
        powershell("bits.ps1"),
        "download empty spaced refused",
        false,
    );
}
