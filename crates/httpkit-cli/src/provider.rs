//! [`DirProvider`]: a [`FileProvider`] over a directory, with its own containment check.
//!
//! The library hands over validated segments and says a provider MUST still check containment.
//! This one joins the segments onto the canonical root, canonicalises the result (which resolves
//! symlinks and junctions), requires it to start with the canonical root and to be a regular
//! file, and only then opens it. A link that leaves the root, a directory, a device or a missing
//! file all look like "no such file" (404) to the client, so the answer does not disclose which.
//!
//! One residual race remains and is not closable with `std` alone: between the canonicalisation
//! and the open, someone with write access to the served directory can swap a path component for
//! a link. Do not serve a directory that untrusted users can write to.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use std::time::UNIX_EPOCH;

use httpkit::cond::weak_etag;
use httpkit::{FileInfo, FileProvider, SafePath};

struct Open {
    key: String,
    file: File,
}

/// Serves the regular files below one canonical root directory, read-only.
///
/// One provider belongs to one connection: it keeps the most recently opened file open, so a
/// transfer reads one inode even if the name is replaced meanwhile. A file that shrinks while
/// being sent makes `read_at` return `Ok(0)`, which the library turns into an aborted connection.
pub struct DirProvider {
    root: Arc<PathBuf>,
    open: RefCell<Option<Open>>,
}

impl DirProvider {
    /// A provider for `root`, which must be an existing directory.
    ///
    /// # Errors
    ///
    /// The root cannot be canonicalised or is not a directory.
    pub fn new(root: &Path) -> io::Result<Self> {
        Ok(Self::with_root(Arc::new(canonical_root(root)?)))
    }

    /// A provider over an already canonical root (see [`canonical_root`]); cheap enough to make
    /// one per connection.
    #[must_use]
    pub fn with_root(root: Arc<PathBuf>) -> Self {
        Self {
            root,
            open: RefCell::new(None),
        }
    }

    /// Maps `path` to an open regular file inside the root, or `None`.
    fn locate(&self, path: &SafePath) -> io::Result<Option<(File, u64)>> {
        if path.segments().is_empty() {
            return Ok(None);
        }
        let mut joined = PathBuf::from(&*self.root);
        for segment in path.segments() {
            joined.push(segment);
        }
        let canon = match fs::canonicalize(&joined) {
            Ok(c) => c,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::NotADirectory
                        | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if !canon.starts_with(&*self.root) {
            return Ok(None);
        }
        // Check before opening: opening a FIFO can block and a directory cannot be opened on
        // every platform.
        if !fs::metadata(&canon)?.is_file() {
            return Ok(None);
        }
        let file = File::open(&canon)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Ok(None);
        }
        Ok(Some((file, meta.len())))
    }
}

/// Canonicalises `root` and requires it to be a directory.
///
/// # Errors
///
/// The path does not exist, cannot be resolved or is not a directory.
pub fn canonical_root(root: &Path) -> io::Result<PathBuf> {
    let canon = fs::canonicalize(root)?;
    if !fs::metadata(&canon)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a directory", root.display()),
        ));
    }
    Ok(canon)
}

impl FileProvider for DirProvider {
    fn file_len(&self, path: &SafePath) -> io::Result<Option<u64>> {
        let Some((file, len)) = self.locate(path)? else {
            *self.open.borrow_mut() = None;
            return Ok(None);
        };
        *self.open.borrow_mut() = Some(Open {
            key: path.to_url_path(),
            file,
        });
        Ok(Some(len))
    }

    fn file_info(&self, path: &SafePath) -> io::Result<Option<FileInfo>> {
        let Some(len) = self.file_len(path)? else {
            return Ok(None);
        };
        let mut info = FileInfo::new(len);
        // The validators are weak: a modification time counted in seconds cannot tell two writes in
        // the same second apart. They answer `If-None-Match` and `If-Modified-Since`, never `If-Range`.
        let modified = self
            .open
            .borrow()
            .as_ref()
            .and_then(|o| o.file.metadata().ok())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        if let Some(t) = modified {
            info = info
                .with_etag(weak_etag(len, t))
                .with_last_modified(t, false);
        }
        Ok(Some(info))
    }

    fn read_at(&self, path: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut slot = self.open.borrow_mut();
        let key = path.to_url_path();
        if slot.as_ref().is_none_or(|o| o.key != key) {
            let Some((file, _)) = self.locate(path)? else {
                *slot = None;
                return Err(io::Error::from(io::ErrorKind::NotFound));
            };
            *slot = Some(Open { key, file });
        }
        let Some(open) = slot.as_mut() else {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        };
        open.file.seek(SeekFrom::Start(offset))?;
        open.file.read(buf)
    }
}
