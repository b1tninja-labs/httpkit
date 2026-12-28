//! The served directory, what lies outside it, and `httpkit serve` over it.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// In every file outside the served directory, and in none inside it.
pub const MARKER: &str = "OUTSIDE-THE-ROOT";
/// The content of `inside.txt`.
pub const INSIDE: &str = "inside-content-0123456789";
/// The size of `big.bin`, whose octet `i` is `i % 251`.
pub const BIG: usize = 1024 * 1024;
/// The modification time of every file, 2020-01-02 03:04:05 UTC.
const MODIFIED: u64 = 1_577_934_245;

pub fn pattern(length: usize) -> Vec<u8> {
    (0..length)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// Request paths, sent as written, and the status each one gets. None may bring back [`MARKER`].
const HOSTILE: &[(u16, &str)] = &[
    (400, "/../marker.txt"),
    (400, "/%2e%2e/marker.txt"),
    (400, "/sub/../../marker.txt"),
    (400, "/sub/%2E%2E/%2E%2E/marker.txt"),
    (400, "/..%2fmarker.txt"),
    (400, "/..%5cmarker.txt"),
    (400, "/..\\marker.txt"),
    (400, "/sub\\..\\..\\marker.txt"),
    (400, "/%252e%252e/marker.txt"),
    (400, "/%252e%252e%252fmarker.txt"),
    (400, "/.../marker.txt"),
    (400, "/..%20/marker.txt"),
    (400, "/%c0%ae%c0%ae/marker.txt"),
    (400, "//marker.txt"),
    (400, "/inside.txt%00"),
    (400, "/inside.txt::$DATA"),
    (400, "/inside.txt%3a%3a$DATA"),
    (400, "/inside.txt:stream"),
    (400, "/sub:$I30:$INDEX_ALLOCATION/nested.txt"),
    (400, "/inside.txt."),
    (400, "/inside.txt%20"),
    (400, "/nul"),
    (400, "/NUL.txt"),
    (400, "/con"),
    (400, "/COM1"),
    (400, "/lpt1.log"),
    (400, "/CONIN$"),
    (400, "/C:/Windows/win.ini"),
    (400, "/c%3a%5cwindows%5cwin.ini"),
    (400, "/%5c%5c127.0.0.1%5cc$%5cwindows%5cwin.ini"),
    (400, "//127.0.0.1/c$/windows/win.ini"),
    // A junction (a symbolic link elsewhere) that leaves the root, and the directory beyond it.
    (404, "/out/marker.txt"),
    (404, "/OUT/marker.txt"),
    (404, "/out"),
    // Well-formed names of nothing.
    (404, "/marker.txt"),
    (404, "/outside/marker.txt"),
    (404, "/inside~1.txt"),
];

pub struct Fixture {
    /// Holds `marker.txt`, `outside/marker.txt`, `hostile.txt` and the served `root`.
    pub dir: PathBuf,
}

fn write(path: &Path, content: &[u8]) {
    fs::write(path, content).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(MODIFIED))
        .unwrap();
}

/// A link to a directory: a junction on Windows, which needs no privilege.
fn link(to: &Path, at: &Path) {
    #[cfg(windows)]
    {
        let done = Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(at)
            .arg(to)
            .output()
            .unwrap();
        assert!(done.status.success(), "mklink: {done:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
}

impl Fixture {
    pub fn new(name: &str) -> Self {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "httpkit-session-interop-{name}-{}-{nanos}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::SeqCst)
        ));
        let root = dir.join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(dir.join("outside")).unwrap();
        write(&dir.join("marker.txt"), MARKER.as_bytes());
        write(&dir.join("outside/marker.txt"), MARKER.as_bytes());
        write(&root.join("inside.txt"), INSIDE.as_bytes());
        write(&root.join("a b.txt"), b"spaced");
        write(&root.join("sub/nested.txt"), b"nested");
        write(&root.join("empty"), b"");
        write(&root.join("big.bin"), &pattern(BIG));
        link(&dir.join("outside"), &root.join("out"));
        let mut list = String::new();
        for (status, path) in Self::hostile_in(&dir) {
            writeln!(list, "{status} {path}").unwrap();
        }
        fs::write(dir.join("hostile.txt"), list).unwrap();
        Self { dir }
    }

    /// [`HOSTILE`], and the marker by its own absolute name.
    fn hostile_in(dir: &Path) -> Vec<(u16, String)> {
        let mut all: Vec<(u16, String)> = HOSTILE
            .iter()
            .map(|(status, path)| (*status, (*path).to_owned()))
            .collect();
        let marker = dir.join("marker.txt").display().to_string();
        let slashed = marker.replace('\\', "/");
        let status = if cfg!(windows) { 400 } else { 404 };
        all.push((status, format!("/{}", slashed.trim_start_matches('/'))));
        all
    }

    pub fn hostile(&self) -> Vec<(u16, String)> {
        Self::hostile_in(&self.dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // The link first, so that nothing is removed through it.
        let link = self.dir.join("root/out");
        let _ = fs::remove_dir(&link).or_else(|_| fs::remove_file(&link));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// `httpkit serve` on a port of the system's choosing, with the lines it has logged.
pub struct Serve {
    child: Child,
    pub base: String,
    log: Arc<Mutex<Vec<String>>>,
}

impl Serve {
    pub fn start(fixture: &Fixture) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_httpkit"))
            .arg("serve")
            .arg(fixture.dir.join("root"))
            // `--max-seconds` only ends a server that a killed test run left behind.
            .args(["--listen", "127.0.0.1:0", "--max-seconds", "900"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let address = line.trim().strip_prefix("listening on ").unwrap();
        assert!(address.starts_with("127.0.0.1:"), "{address}");
        let base = format!("http://{address}");
        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let kept = Arc::clone(&log);
        thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                kept.lock().unwrap().push(line);
            }
        });
        Self { child, base, log }
    }

    /// The first `count` log lines, waited for.
    pub fn log(&self, count: usize) -> Vec<String> {
        for _ in 0..500 {
            let log = self.log.lock().unwrap();
            if log.len() >= count {
                return log[..count].to_vec();
            }
            drop(log);
            thread::sleep(Duration::from_millis(10));
        }
        panic!("the server logged fewer than {count} lines: {:?}", self.log);
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
