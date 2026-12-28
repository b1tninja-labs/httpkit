//! curl against `httpkit serve`, driven from here.

use std::fs;
use std::path::{Path, PathBuf};

use super::fixture::{BIG, Fixture, INSIDE, MARKER, Serve, pattern};
use super::peers::program;

struct Curl {
    base: String,
    dir: PathBuf,
}

/// What one invocation produced.
struct Run {
    ok: bool,
    /// Every response head.
    heads: String,
    /// The content of the last transfer.
    body: Vec<u8>,
    /// What `-w` wrote: status, octets uploaded and new connections, for each transfer.
    stats: String,
}

impl Curl {
    fn run(&self, arguments: &[&str], paths: &[&str]) -> Run {
        let name = std::env::var("HTTPKIT_CURL").unwrap_or_else(|_| "curl".into());
        let mut command = program(&name);
        let heads = self.dir.join("heads");
        let body = self.dir.join("body");
        let _ = fs::remove_file(&heads);
        let _ = fs::remove_file(&body);
        // `-q` first: no configuration file of the user's. `-g`: no URL globbing.
        command.args(["-q", "-sS", "-g", "--proto", "=http", "--noproxy", "*"]);
        command.args(["--max-time", "60"]);
        command.args(["-w", "%{http_code} %{size_upload} %{num_connects};"]);
        command.arg("-D").arg(&heads);
        command.args(arguments);
        for path in paths {
            command.arg("-o").arg(&body);
            command.arg(format!("{}{path}", self.base));
        }
        let output = command.output().expect("curl did not start");
        let run = Run {
            ok: output.status.success(),
            heads: fs::read_to_string(&heads).unwrap_or_default(),
            body: fs::read(&body).unwrap_or_default(),
            stats: String::from_utf8_lossy(&output.stdout).into_owned(),
        };
        assert!(
            !run.body
                .windows(MARKER.len())
                .any(|w| w == MARKER.as_bytes()),
            "the marker came back for {paths:?} {arguments:?}"
        );
        run
    }

    /// One transfer written to `file`, which `-C` reads first.
    fn run_to(&self, arguments: &[&str], path: &str, file: &Path) -> Run {
        let mut all = arguments.to_vec();
        all.extend(["-o", text(file)]);
        let url = format!("{}{path}", self.base);
        all.push(&url);
        self.run(&all, &[])
    }

    /// One transfer that must succeed with `status`.
    fn get(&self, arguments: &[&str], path: &str, status: u16) -> Run {
        let run = self.run(arguments, &[path]);
        assert!(run.ok, "{path}: {} {}", run.stats, run.heads);
        assert!(
            run.stats.starts_with(&format!("{status} ")),
            "{path} {arguments:?}: {} {}",
            run.stats,
            run.heads
        );
        run
    }
}

fn has(run: &Run, line: &str) -> bool {
    run.heads.lines().any(|l| l.eq_ignore_ascii_case(line))
}

fn field<'a>(run: &'a Run, name: &str) -> &'a str {
    run.heads
        .lines()
        .filter_map(|l| l.split_once(": "))
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v)
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
#[ignore = "needs curl: cargo test --test interop -- --ignored curl"]
// One server and one client, case after case.
#[allow(clippy::too_many_lines)]
fn curl_against_serve() {
    let fixture = Fixture::new("curl");
    let server = Serve::start(&fixture);
    let dir = fixture.dir.join("curl");
    fs::create_dir_all(&dir).unwrap();
    let curl = Curl {
        base: server.base.clone(),
        dir: dir.clone(),
    };

    let got = curl.get(&[], "/inside.txt", 200);
    assert_eq!(got.body, INSIDE.as_bytes());
    assert!(has(&got, "content-length: 25") && has(&got, "accept-ranges: bytes"));
    let etag = field(&got, "etag").to_owned();
    assert!(etag.starts_with("W/\""), "{}", got.heads);
    let modified = field(&got, "last-modified").to_owned();
    assert_eq!(modified, "Thu, 02 Jan 2020 03:04:05 GMT");
    let head = curl.get(&["-I"], "/inside.txt", 200);
    assert!(has(&head, "content-length: 25") && has(&head, &format!("etag: {etag}")));

    // Several transfers, one connection, a 404 and a 304 among them.
    let paths = [
        "/inside.txt",
        "/sub/nested.txt",
        "/nosuch",
        "/a%20b.txt",
        "/empty",
    ];
    let reuse = curl.run(&[], &paths);
    assert_eq!(reuse.stats, "200 0 1;200 0 0;404 0 0;200 0 0;200 0 0;");
    let none = format!("If-None-Match: {etag}");
    let reuse = curl.run(&["-H", &none], &["/inside.txt", "/inside.txt"]);
    assert_eq!(reuse.stats, "304 0 1;304 0 0;");
    let keep = ["--http1.0", "-H", "Connection: keep-alive"];
    let kept = curl.run(&keep, &["/inside.txt", "/inside.txt"]);
    assert!(has(&kept, "connection: keep-alive"), "{}", kept.heads);
    assert_eq!(kept.stats, "200 0 1;200 0 0;");

    // Ranges.
    for (range, content, content_range) in [
        ("7-13", "content", "bytes 7-13/25"),
        ("-5", "56789", "bytes 20-24/25"),
        ("20-", "56789", "bytes 20-24/25"),
    ] {
        let part = curl.get(&["-r", range], "/inside.txt", 206);
        assert_eq!(part.body, content.as_bytes(), "{range}");
        assert_eq!(field(&part, "content-range"), content_range);
    }
    let both = curl.get(&["-r", "0-1,3-4"], "/inside.txt", 200);
    assert_eq!(both.body, INSIDE.as_bytes());
    let past = curl.get(&["-r", "25-"], "/inside.txt", 416);
    assert_eq!(field(&past, "content-range"), "bytes */25");

    // Resume: `-C -` asks from the size of what is there.
    let partial = dir.join("partial");
    fs::write(&partial, &pattern(BIG)[..100_000]).unwrap();
    for expected in ["206 0 1;", "416 0 1;"] {
        // The second time the file is complete, the answer is 416 and curl counts that a success.
        let resume = curl.run_to(&["-C", "-"], "/big.bin", &partial);
        assert!(resume.ok, "{}", resume.heads);
        assert_eq!(resume.stats, expected);
        assert!(fs::read(&partial).unwrap() == pattern(BIG));
    }

    // Conditional requests as curl makes them.
    let saved = dir.join("etag");
    curl.get(&["--etag-save", text(&saved)], "/inside.txt", 200);
    assert_eq!(fs::read_to_string(&saved).unwrap().trim_end(), etag);
    let same = curl.get(&["--etag-compare", text(&saved)], "/inside.txt", 304);
    assert_eq!(same.body, b"");
    let copy = dir.join("copy");
    // `-R` gives the copy the server's `Last-Modified`, which `-z` then sends.
    let first = curl.run_to(&["-R"], "/inside.txt", &copy);
    assert_eq!(first.stats, "200 0 1;");
    let again = curl.get(&["-z", text(&copy)], "/inside.txt", 304);
    assert_eq!(again.body, b"");
    let older = curl.get(&["-z", "1 Jan 2020 00:00:00 GMT"], "/inside.txt", 200);
    assert_eq!(older.body, INSIDE.as_bytes());
    curl.get(&["-z", "-1 Jan 2020 00:00:00 GMT"], "/inside.txt", 412);
    let if_match = format!("If-Match: {etag}");
    curl.get(&["-H", &if_match], "/inside.txt", 412);
    for validator in [&etag, &modified] {
        let if_range = format!("If-Range: {validator}");
        let whole = curl.get(&["-r", "7-", "-H", &if_range], "/inside.txt", 200);
        assert_eq!(whole.body, INSIDE.as_bytes());
    }

    // OPTIONS and refusals.
    let asterisk = curl.get(&["-X", "OPTIONS", "--request-target", "*"], "", 200);
    assert!(
        has(&asterisk, "allow: GET, HEAD, OPTIONS"),
        "{}",
        asterisk.heads
    );
    for (method, status) in [
        ("POST", 405),
        ("DELETE", 405),
        ("TRACE", 405),
        ("LOCK", 501),
    ] {
        let refused = curl.get(&["-X", method], "/inside.txt", status);
        assert!(has(&refused, "connection: close"), "{}", refused.heads);
    }
    let upload = dir.join("upload");
    fs::write(&upload, pattern(4 * BIG)).unwrap();
    // Waiting for `100 Continue`: the refusal comes first and no content leaves curl.
    let waiting = ["--expect100-timeout", "30", "-T", text(&upload)];
    let refused = curl.get(&waiting, "/inside.txt", 405);
    assert!(refused.stats.starts_with("405 0 "), "{}", refused.stats);
    // Pushing it at once: the answer must still arrive, however the upload ends.
    let pushed = curl.run(&["-H", "Expect:", "-T", text(&upload)], &["/inside.txt"]);
    assert!(pushed.stats.starts_with("405 "), "{}", pushed.stats);
    assert_eq!(
        fs::read(fixture.dir.join("root/inside.txt")).unwrap(),
        INSIDE.as_bytes()
    );

    // Hostile paths, as written.
    for (status, path) in fixture.hostile() {
        // curl itself will not put these in a request line.
        if path.contains(' ') {
            continue;
        }
        curl.get(&["--path-as-is"], &path, status);
    }
    // And as curl rewrites them by default.
    for path in ["/../marker.txt", "/sub/%2e%2e/%2e%2e/marker.txt"] {
        curl.get(&[], path, 404);
    }
    assert_eq!(curl.get(&[], "/inside.txt", 200).body, INSIDE.as_bytes());
}
