//! Running the peer programs, and the tests that use them.

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::{client, server};

fn script(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/interop")
        .join(name)
}

/// A command that uses no proxy and sends nothing home.
pub fn program(name: &str) -> Command {
    let mut command = Command::new(name);
    for proxy in ["http_proxy", "https_proxy", "all_proxy"] {
        command.env_remove(proxy);
        command.env_remove(proxy.to_uppercase());
    }
    command
        .env("NO_PROXY", "*")
        .env("GOPROXY", "off")
        .env("GOTOOLCHAIN", "local")
        .env("GOTELEMETRY", "off")
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE", "true")
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false")
        .stdin(Stdio::null());
    command
}

fn python() -> Command {
    program(&std::env::var("HTTPKIT_PYTHON").unwrap_or_else(|_| "python".into()))
}

fn run_script(mut command: Command, name: &str) -> Command {
    command.arg(script(name));
    command
}

fn powershell() -> Command {
    let mut command = program("powershell");
    command.args(["-NoProfile", "-NonInteractive"]);
    command.args(["-ExecutionPolicy", "Bypass", "-File"]);
    run_script(command, "client.ps1")
}

fn go(mode: &str) -> Command {
    let mut command = program("go");
    command.arg("run").arg(script("peer.go")).arg(mode);
    command
}

fn dotnet(mode: &str) -> Command {
    let mut command = program("dotnet");
    command.arg("run").arg(script("peer.cs")).args(["--", mode]);
    command
}

/// Runs a client program against this crate's server. It must succeed and report `cases`.
fn their_client(mut command: Command, cases: &str) {
    let base = server::start();
    let mut child = command
        .arg(base)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the peer program did not start");
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let out = thread::spawn(move || {
        let mut s = String::new();
        out.read_to_string(&mut s).map(|_| s)
    });
    let err = thread::spawn(move || {
        let mut s = String::new();
        err.read_to_string(&mut s).map(|_| s)
    });
    let end = Instant::now() + Duration::from_secs(180);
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
    let out = out.join().unwrap().unwrap();
    let err = err.join().unwrap().unwrap();
    println!("{out}{err}");
    let ok: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("ok ")).collect();
    let expected: Vec<&str> = cases.split_whitespace().collect();
    assert!(status.success(), "{status}\n{out}{err}");
    assert_eq!(ok, expected, "{out}{err}");
}

/// A server program, ended when dropped.
struct Server {
    child: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        // `go run` and `dotnet run` leave the server in a child of their own, so every server
        // program also ends when its standard input does.
        drop(self.child.stdin.take());
        let end = Instant::now() + Duration::from_secs(5);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts a server program, which prints the port it bound.
fn their_server(mut command: Command) -> Server {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("the peer program did not start");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let mut server = Server { child, port: 0 };
    server.port = line.trim().parse().expect("the server printed no port");
    server
}

/// What every full client program covers, in this order.
const CASES: &str = "hello head reuse chunked big bigchunked upload chunked-upload expect \
                     redirects status refuse-deny refuse-413";

#[test]
#[ignore = "needs python: cargo test --test interop -- --ignored python"]
fn python_client_against_our_server() {
    let cases = format!("{CASES} refuse-417");
    their_client(run_script(python(), "client.py"), &cases);
}

#[test]
#[ignore = "needs python: cargo test --test interop -- --ignored python"]
fn our_client_against_python_server() {
    let mut command = python();
    command.arg("-u");
    let server = their_server(run_script(command, "server.py"));
    let peer = client::Peer {
        sends_until_close: true,
        ..client::Peer::default()
    };
    client::suite(server.port, &peer);
}

#[test]
#[ignore = "needs node: cargo test --test interop -- --ignored node"]
fn node_client_against_our_server() {
    let cases = format!("{CASES} refuse-417");
    their_client(run_script(program("node"), "client.js"), &cases);
}

#[test]
#[ignore = "needs node: cargo test --test interop -- --ignored node"]
fn our_client_against_node_server() {
    let server = their_server(run_script(program("node"), "server.js"));
    let peer = client::Peer {
        sends_until_close: true,
        ..client::Peer::default()
    };
    client::suite(server.port, &peer);
}

#[test]
#[ignore = "needs java 17+: cargo test --test interop -- --ignored java"]
fn java_client_against_our_server() {
    their_client(run_script(program("java"), "Client.java"), CASES);
}

#[test]
#[ignore = "needs java 17+: cargo test --test interop -- --ignored java"]
fn our_client_against_java_server() {
    let server = their_server(run_script(program("java"), "Server.java"));
    // The JDK server answers `Expect` before the handler runs, and writes its own framing fields.
    let peer = client::Peer {
        refuses_before_continue: false,
        sends_other_codings: false,
        ..client::Peer::default()
    };
    client::suite(server.port, &peer);
}

#[test]
#[ignore = "needs the .NET 10 SDK: cargo test --test interop -- --ignored dotnet"]
fn dotnet_client_against_our_server() {
    let cases = format!("{CASES} refuse-417");
    their_client(dotnet("client"), &cases);
}

#[test]
#[ignore = "needs the .NET 10 SDK: cargo test --test interop -- --ignored dotnet"]
fn our_client_against_dotnet_kestrel() {
    let server = their_server(dotnet("kestrel"));
    client::suite(server.port, &client::Peer::default());
}

#[test]
#[ignore = "needs the .NET 10 SDK and http.sys: cargo test --test interop -- --ignored dotnet"]
fn our_client_against_dotnet_httplistener() {
    let server = their_server(dotnet("listener"));
    // http.sys writes the framing itself, and `HttpListener` has no trailers.
    let peer = client::Peer {
        host: "localhost",
        sends_trailers: false,
        sends_other_codings: false,
        ..client::Peer::default()
    };
    client::suite(server.port, &peer);
}

#[test]
#[ignore = "needs Windows PowerShell: cargo test --test interop -- --ignored powershell"]
fn powershell_client_against_our_server() {
    their_client(
        powershell(),
        "hello head reuse chunked big upload chunked-upload expect pipeline redirects refuse-deny",
    );
}

#[test]
#[ignore = "needs go: cargo test --test interop -- --ignored go"]
fn go_client_against_our_server() {
    let cases = format!("{CASES} refuse-417");
    their_client(go("client"), &cases);
}

#[test]
#[ignore = "needs go: cargo test --test interop -- --ignored go"]
fn our_client_against_go_server() {
    let server = their_server(go("server"));
    client::suite(server.port, &client::Peer::default());
}
