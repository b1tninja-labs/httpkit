//! curl against this crate's server. curl is driven from here, one invocation a case.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use super::peers::program;
use super::server::{self, BIG, pattern};

struct Curl {
    base: String,
    dir: PathBuf,
}

/// What one invocation produced.
struct Run {
    ok: bool,
    /// Every response head, interim ones included.
    heads: String,
    body: Vec<u8>,
    /// What `-w` wrote: status, octets uploaded and new connections, for each transfer.
    stats: String,
}

impl Curl {
    fn run(&self, arguments: &[&str], paths: &[&str]) -> Run {
        let name = std::env::var("HTTPKIT_CURL").unwrap_or_else(|_| "curl".into());
        let mut command: Command = program(&name);
        let heads = self.dir.join("heads");
        let body = self.dir.join("body");
        let _ = fs::remove_file(&heads);
        let _ = fs::remove_file(&body);
        // `-q` first: no configuration file of the user's.
        command.args(["-q", "-sS", "--noproxy", "*", "--max-time", "60"]);
        command.args(["-w", "%{http_code} %{size_upload} %{num_connects};"]);
        command.arg("-D").arg(&heads);
        command.args(arguments);
        for path in paths {
            command.arg("-o").arg(&body);
            command.arg(format!("{}{path}", self.base));
        }
        let output = command.output().expect("curl did not start");
        Run {
            ok: output.status.success(),
            heads: fs::read_to_string(&heads).unwrap_or_default(),
            body: fs::read(&body).unwrap_or_default(),
            stats: String::from_utf8_lossy(&output.stdout).into_owned(),
        }
    }

    /// One transfer that must succeed with `status`.
    fn get(&self, arguments: &[&str], path: &str, status: u16) -> Run {
        let run = self.run(arguments, &[path]);
        assert!(run.ok, "{path}: {} {}", run.stats, run.heads);
        assert!(
            run.stats.starts_with(&format!("{status} ")),
            "{path}: {} {}",
            run.stats,
            run.heads
        );
        run
    }

    fn file(&self, name: &str, content: &[u8]) -> String {
        let path = self.dir.join(name);
        fs::write(&path, content).unwrap();
        format!("@{}", path.display())
    }
}

fn has(run: &Run, line: &str) -> bool {
    run.heads.lines().any(|l| l.eq_ignore_ascii_case(line))
}

#[test]
#[ignore = "needs curl: cargo test --test interop -- --ignored curl"]
fn curl_against_our_server() {
    let dir = std::env::temp_dir().join(format!("httpkit-interop-curl-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let curl = Curl {
        base: server::start(),
        dir: dir.clone(),
    };

    let hello = curl.get(&[], "/hello", 200);
    assert_eq!(hello.body, b"hello");
    let head = curl.get(&["-I"], "/hello", 200);
    assert!(has(&head, "content-length: 5"), "{}", head.heads);

    // Four transfers, one connection.
    let reuse = curl.run(&[], &["/hello", "/chunked", "/hello", "/status204"]);
    assert!(reuse.ok);
    assert_eq!(reuse.stats, "200 0 1;200 0 0;200 0 0;204 0 0;");

    // HTTP/1.0 stays open only when asked to.
    let keep = ["--http1.0", "-H", "Connection: keep-alive"];
    let kept = curl.run(&keep, &["/hello", "/hello"]);
    assert!(
        kept.ok && has(&kept, "connection: keep-alive"),
        "{}",
        kept.heads
    );
    assert_eq!(kept.stats, "200 0 1;200 0 0;");
    // As to a proxy, which is this server: absolute-form, to a name that is never looked up.
    let proxy = ["--noproxy", "", "-x", &curl.base, "--request-target"];
    let mut arguments = proxy.to_vec();
    arguments.push("http://elsewhere.invalid/hello");
    assert_eq!(curl.get(&arguments, "/", 200).body, b"hello");
    curl.get(&["-X", "OPTIONS", "--request-target", "*"], "", 404);

    let chunked = curl.get(&[], "/chunked", 200);
    assert!(has(&chunked, "transfer-encoding: chunked"));
    assert!(chunked.body.starts_with(b"part0;part1;") && chunked.body.len() == 60);
    let old = curl.get(&["--http1.0"], "/chunked", 200);
    assert!(has(&old, "x-version: 1.0") && has(&old, "connection: close"));
    assert_eq!(old.body, chunked.body);

    for path in ["/big", "/bigchunked"] {
        assert!(curl.get(&[], path, 200).body == pattern(BIG), "{path}");
    }

    let upload = pattern(4 * 1024 * 1024);
    let at = curl.file("upload", &upload);
    let sent = curl.get(&["--data-binary", &at, "-H", "Expect:"], "/echo", 200);
    assert!(sent.body == upload && has(&sent, "x-expect: 0"));
    let chunked = ["--data-binary", &at, "-H", "Transfer-Encoding: chunked"];
    let sent = curl.get(&chunked, "/echo", 200);
    assert!(sent.body == upload && has(&sent, "x-chunked: 1"));
    // curl waits for `100 Continue` here; the long time-out means it was not sent late.
    let waiting = ["--data-binary", &at, "-H", "Expect: 100-continue"];
    let mut arguments = waiting.to_vec();
    arguments.extend(["--expect100-timeout", "60"]);
    let sent = curl.get(&arguments, "/echo", 200);
    assert!(sent.body == upload && has(&sent, "x-expect: 1"));
    assert!(sent.heads.starts_with("HTTP/1.1 100 "), "{}", sent.heads);

    for (status, path) in [(302, "/r302"), (303, "/r303")] {
        let moved = curl.get(&["-L", "-d", "gone"], path, 200);
        assert_eq!(moved.body, b"hello", "{status}");
    }
    for path in ["/r307", "/r308"] {
        assert_eq!(curl.get(&["-L", "-d", "kept"], path, 200).body, b"kept");
    }

    curl.get(&[], "/status304", 304);
    curl.get(&[], "/nosuch", 404);

    // Refused before the content: none of it leaves curl.
    let denied = curl.get(&arguments, "/deny", 403);
    assert!(denied.stats.starts_with("403 0 "), "{}", denied.stats);
    let over = curl.file("over", &pattern(BIG + 1));
    let mut arguments = vec!["--data-binary", &over, "-H", "Expect: 100-continue"];
    arguments.extend(["--expect100-timeout", "60"]);
    let large = curl.get(&arguments, "/echo", 413);
    assert!(large.stats.starts_with("413 0 "), "{}", large.stats);
    // Refused with the content on its way: the answer still arrives, so the close lingered.
    let unasked = curl.get(&["--data-binary", &at, "-H", "Expect:"], "/deny", 403);
    assert_eq!(unasked.body, b"denied\n");
    curl.get(&["--data-binary", &over, "-H", "Expect:"], "/echo", 413);
    curl.get(&["-H", "Expect: 200-ok"], "/hello", 417);
    curl.get(&["-X", "CONNECT"], "/hello", 501);
    // curl 8.19 sends this with a `Content-Length` as well unless told not to (8.23 does not), and
    // the two together are a 400 before the coding is looked at.
    let mut coded = vec!["-H", "Transfer-Encoding: gzip, chunked", "-d", "x"];
    coded.extend(["-H", "Content-Length:"]);
    curl.get(&coded, "/echo", 501);
    let long = format!("X-Long: {}", "a".repeat(20_000));
    curl.get(&["-H", &long], "/hello", 431);

    fs::remove_dir_all(dir).unwrap();
}
