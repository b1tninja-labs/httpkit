//! Argument parsing, `check` output and the real binary.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::{TempDir, fixture_dir};
use httpkit_cli::args::{self, Command as Cmd};
use httpkit_cli::run_with;

fn argv(s: &[&str]) -> Vec<String> {
    s.iter().map(|a| (*a).to_owned()).collect()
}

fn exec(args: &[&str], stdin: &[u8]) -> (i32, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_with(&argv(args), &mut &stdin[..], &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

// ---- argument parsing ----

#[test]
fn serve_defaults() {
    let Ok(Cmd::Serve(s)) = args::parse(&argv(&["serve", "somewhere"])) else {
        panic!("expected serve");
    };
    assert_eq!(s.dir.to_str(), Some("somewhere"));
    assert_eq!(s.listen.to_string(), "127.0.0.1:8080");
    assert_eq!(s.max_connections, 64);
    assert_eq!(s.head_timeout, Duration::from_secs(10));
    assert_eq!(s.idle_timeout, Duration::from_secs(30));
    assert_eq!(s.max_runtime, None);
    assert!(!s.quiet);
}

#[test]
fn serve_all_options_in_both_spellings() {
    let a = args::parse(&argv(&[
        "serve",
        "--listen",
        "0.0.0.0:0",
        "d",
        "--max-connections=3",
        "--head-timeout",
        "2.5",
        "--idle-timeout=7",
        "--max-seconds",
        "1",
        "--quiet",
    ]));
    let Ok(Cmd::Serve(s)) = a else {
        panic!("{a:?}");
    };
    assert_eq!(s.listen.to_string(), "0.0.0.0:0");
    assert_eq!(s.max_connections, 3);
    assert_eq!(s.head_timeout, Duration::from_millis(2500));
    assert_eq!(s.idle_timeout, Duration::from_secs(7));
    assert_eq!(s.max_runtime, Some(Duration::from_secs(1)));
    assert!(s.quiet);
}

#[test]
fn check_options() {
    assert_eq!(
        args::parse(&argv(&["check"])),
        Ok(Cmd::Check(args::CheckArgs {
            file: None,
            head: false
        }))
    );
    let Ok(Cmd::Check(c)) = args::parse(&argv(&["check", "--head", "req.txt"])) else {
        panic!();
    };
    assert!(c.head);
    assert_eq!(c.file.as_deref().and_then(|p| p.to_str()), Some("req.txt"));
    let Ok(Cmd::Check(c)) = args::parse(&argv(&["check", "-"])) else {
        panic!();
    };
    assert_eq!(c.file, None);
}

#[test]
fn bad_command_lines_are_one_line_usage_errors_with_exit_2() {
    let bad: &[&[&str]] = &[
        &[],
        &["frob"],
        &["--frob"],
        &["serve"],
        &["serve", "d", "e"],
        &["serve", "d", "--frob"],
        &["serve", "d", "--quiet=yes"],
        &["serve", "d", "--listen"],
        &["serve", "d", "--listen", "nonsense"],
        &["serve", "d", "--listen", "localhost:80"],
        &["serve", "d", "--max-connections", "0"],
        &["serve", "d", "--max-connections", "-1"],
        &["serve", "d", "--max-connections", "x"],
        &["serve", "d", "--head-timeout", "0"],
        &["serve", "d", "--idle-timeout", "nan"],
        &["serve", "d", "--max-seconds", "abc"],
        &["check", "a", "b"],
        &["check", "--frob"],
    ];
    for a in bad {
        let (code, out, err) = exec(a, b"");
        assert_eq!(code, 2, "{a:?}");
        assert_eq!(out, "", "{a:?}");
        assert_eq!(err.lines().count(), 1, "{a:?}: {err:?}");
        assert!(err.starts_with("httpkit: "), "{err}");
    }
}

#[test]
fn help_and_version() {
    let (code, out, _) = exec(&["--help"], b"");
    assert_eq!(code, 0);
    assert!(out.contains("httpkit serve <DIR>"));
    assert!(
        out.contains("loopback"),
        "help must say a non-loopback address is explicit"
    );
    assert!(
        out.contains("answered\n                          408")
            && out.contains("closed without a response"),
        "help must document what each timeout does"
    );
    assert_eq!(exec(&["serve", "--help"], b"").1, out);
    assert_eq!(exec(&["-h"], b"").0, 0);
    let (code, out, _) = exec(&["--version"], b"");
    assert_eq!(code, 0);
    assert_eq!(out, format!("httpkit {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn serve_on_a_missing_directory_is_exit_1() {
    let base = TempDir::new("missing");
    let missing = base.path().join("nope");
    let (code, _, err) = exec(
        &[
            "serve",
            missing.to_str().unwrap(),
            "--listen",
            "127.0.0.1:0",
        ],
        b"",
    );
    assert_eq!(code, 1);
    assert!(err.contains("cannot serve"), "{err}");
}

// ---- check ----

const GOOD: &[u8] = b"GET /hello.txt HTTP/1.1\r\nHost: example\r\n\r\n";

#[test]
fn check_accepts_a_valid_request() {
    let (code, out, _) = exec(&["check"], GOOD);
    assert_eq!(code, 0);
    assert_eq!(out, "status: HTTP/1.1 200 OK\nconnection: keep-alive\n");
}

#[test]
fn check_head_prints_the_response_head() {
    let (code, out, _) = exec(&["check", "--head", "-"], GOOD);
    assert_eq!(code, 0);
    assert!(out.contains("  Content-Length: 13"), "{out}");
    assert!(out.contains("  Accept-Ranges: bytes"), "{out}");
}

#[test]
fn check_reports_close_for_connection_close_and_for_http_10() {
    let (code, out, _) = exec(
        &["check"],
        b"GET /hello.txt HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(code, 0);
    assert!(out.contains("connection: close"), "{out}");
    let (_, out, _) = exec(&["check"], b"GET /hello.txt HTTP/1.0\r\n\r\n");
    assert!(out.contains("connection: close"), "{out}");
}

#[test]
fn check_range_and_missing_file() {
    let (code, out, _) = exec(
        &["check"],
        b"GET /boot/data.bin HTTP/1.1\r\nHost: x\r\nRange: bytes=0-9\r\n\r\n",
    );
    assert_eq!(code, 0);
    assert!(out.contains("206 Partial Content"), "{out}");
    let (code, out, _) = exec(&["check"], b"GET /nope HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_eq!(code, 1);
    assert!(
        out.contains("404 Not Found") && out.contains("keep-alive"),
        "{out}"
    );
}

#[test]
fn check_refuses_smuggling_shapes_and_says_close() {
    let cases: &[(&str, &[u8])] = &[
        (
            "TE+CL",
            b"GET /hello.txt HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nContent-Length: 4\r\n\r\n0\r\n\r\n",
        ),
        ("bare LF", b"GET /hello.txt HTTP/1.1\nHost: x\n\n"),
        ("encoded slash", b"GET /..%2fhello.txt HTTP/1.1\r\nHost: x\r\n\r\n"),
        (
            "two Content-Length",
            b"GET /hello.txt HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nContent-Length: 5\r\n\r\n",
        ),
        (
            "space before colon",
            b"GET /hello.txt HTTP/1.1\r\nHost : x\r\n\r\n",
        ),
    ];
    for (name, req) in cases {
        let (code, out, _) = exec(&["check"], req);
        assert_eq!(code, 1, "{name}: {out}");
        assert!(out.contains("status: HTTP/1.1 4"), "{name}: {out}");
        assert!(out.contains("connection: close"), "{name}: {out}");
    }
    let (_, out, _) = exec(
        &["check"],
        b"GET /hello.txt HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    assert!(out.contains("501"), "{out}");
}

#[test]
fn check_nothing_is_answered_behind_a_refusal() {
    let (_, out, _) = exec(
        &["check"],
        b"GET /a HTTP/1.1\nHost: x\n\nGET /hello.txt HTTP/1.1\r\nHost: x\r\n\r\n",
    );
    assert_eq!(out.matches("status:").count(), 1, "{out}");
}

#[test]
fn check_pipelined_requests_report_each_response() {
    let mut req = GOOD.to_vec();
    req.extend_from_slice(b"GET /nope HTTP/1.1\r\nHost: x\r\n\r\n");
    let (code, out, _) = exec(&["check"], &req);
    assert_eq!(code, 0, "exit follows the first response");
    assert_eq!(out.matches("status:").count(), 2, "{out}");
}

#[test]
fn check_incomplete_request_is_reported() {
    let (code, out, _) = exec(&["check"], b"GET /hello.txt HTTP/1.1\r\nHost: x\r\n");
    assert_eq!(code, 1);
    assert!(out.contains("no response"), "{out}");
}

#[test]
fn check_reads_a_file_and_reports_unreadable_input() {
    let dir = TempDir::new("check");
    dir.write("req.bin", GOOD);
    let p = dir.path().join("req.bin");
    let (code, out, _) = exec(&["check", p.to_str().unwrap()], b"ignored");
    assert_eq!(code, 0);
    assert!(out.contains("200 OK"));
    let (code, _, err) = exec(
        &["check", dir.path().join("missing").to_str().unwrap()],
        b"",
    );
    assert_eq!(code, 2);
    assert!(err.contains("cannot read input"), "{err}");
}

#[test]
fn check_refuses_oversized_input() {
    let big = vec![b'a'; 1024 * 1024 + 1];
    let (code, _, err) = exec(&["check"], &big);
    assert_eq!(code, 2);
    assert!(err.contains("larger than"), "{err}");
}

// ---- the binary ----

#[test]
fn binary_version_and_usage_errors() {
    let exe = env!("CARGO_BIN_EXE_httpkit");
    let out = Command::new(exe).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("httpkit {}\n", env!("CARGO_PKG_VERSION"))
    );
    let out = Command::new(exe).arg("--frob").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stderr).lines().count(), 1);
}

#[test]
fn binary_check_reads_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_httpkit"))
        .arg("check")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"GET /x HTTP/1.1\nHost: a\n\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("400 Bad Request"));
}

#[test]
fn binary_serves_prints_the_real_port_and_stops_after_max_seconds() {
    let dir = fixture_dir();
    let mut child = Command::new(env!("CARGO_BIN_EXE_httpkit"))
        .arg("serve")
        .arg(dir.path())
        .args(["--listen", "127.0.0.1:0", "--max-seconds", "10", "--quiet"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let addr = line
        .trim()
        .strip_prefix("listening on ")
        .expect("announcement");
    assert!(!addr.ends_with(":0"), "must print the real port: {addr}");
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s.write_all(b"GET /hello.txt HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut reply = Vec::new();
    s.read_to_end(&mut reply).unwrap();
    let reply = String::from_utf8_lossy(&reply);
    assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
    assert!(reply.ends_with("hello, world\n"), "{reply}");
    let status = child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}
