//! The only way the server reaches file content.

use std::collections::BTreeMap;
use std::io;

use crate::sandbox::SafePath;

/// What a provider knows about a file: its length and, optionally, the validators that conditional
/// requests are evaluated against (RFC 9110 section 8.8).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileInfo {
    /// The length in bytes; ignored when [`FileInfo::length_unknown`] is set.
    pub len: u64,
    /// The length is not known before the content is read: the content ends where
    /// [`FileProvider::read_at`] returns `Ok(0)`. See [`FileInfo::unknown_length`].
    pub length_unknown: bool,
    /// The entity tag as it is sent, quotes and any `W/` included (`cond::weak_etag` renders one).
    pub etag: Option<String>,
    /// The modification time in seconds since the Unix epoch.
    pub last_modified: Option<u64>,
    /// Set only if the file cannot have changed twice during the second `last_modified` names (RFC
    /// 9110 section 8.8.2.2); without it an `If-Range` date never matches.
    pub last_modified_is_strong: bool,
}

impl FileInfo {
    /// A file of `len` bytes with no validators.
    #[must_use]
    pub fn new(len: u64) -> Self {
        Self {
            len,
            length_unknown: false,
            etag: None,
            last_modified: None,
            last_modified_is_strong: false,
        }
    }

    /// A file, or generated content, whose length is not known before the response head is
    /// sent. The session asks [`FileProvider::read_at`] for successive pieces until one is
    /// `Ok(0)`, sends an HTTP/1.1 client `Transfer-Encoding: chunked`, and closes the connection
    /// after the content for an HTTP/1.0 client. `Range` is ignored for it.
    ///
    /// Only [`FileProvider::file_info`] can say this; a provider that does so overrides it, and
    /// the session does not then call its [`FileProvider::file_len`].
    ///
    /// `read_at` is not asked to wait and try again: it blocks until it has something, and any
    /// error aborts the connection. To an HTTP/1.1 client the content is then visibly cut short.
    /// To an HTTP/1.0 client an orderly close looks like the end, so a caller whose
    /// [`crate::Session::poll_transmit`] fails should reset the connection if it can.
    #[must_use]
    pub fn unknown_length() -> Self {
        Self {
            length_unknown: true,
            ..Self::new(0)
        }
    }

    /// Sets the entity tag.
    #[must_use]
    pub fn with_etag(mut self, etag: impl Into<String>) -> Self {
        self.etag = Some(etag.into());
        self
    }

    /// Sets the modification time, weakly unless `strong`.
    #[must_use]
    pub fn with_last_modified(mut self, unix_secs: u64, strong: bool) -> Self {
        self.last_modified = Some(unix_secs);
        self.last_modified_is_strong = strong;
        self
    }
}

/// A source of files. Implementations own containment: [`SafePath`] has no traversal in it, but a
/// provider backed by a directory must still refuse symlinks that leave the root.
pub trait FileProvider {
    /// The length of the file at `path`, or `Ok(None)` when there is no such file (404).
    ///
    /// # Errors
    ///
    /// An I/O failure; the server answers 500 and closes.
    fn file_len(&self, path: &SafePath) -> io::Result<Option<u64>>;

    /// The length and validators of the file at `path`, or `Ok(None)` when there is no such file.
    /// The session calls this once per request; the default wraps [`FileProvider::file_len`] and
    /// gives no validators.
    ///
    /// # Errors
    ///
    /// An I/O failure; the server answers 500 and closes.
    fn file_info(&self, path: &SafePath) -> io::Result<Option<FileInfo>> {
        Ok(self.file_len(path)?.map(FileInfo::new))
    }

    /// Reads up to `buf.len()` bytes starting at `offset`. Returning `Ok(0)` for an offset below
    /// the reported length is an error condition (the file shrank): the server aborts the
    /// connection because the `Content-Length` is already promised. For content of
    /// [unknown length](FileInfo::unknown_length), `Ok(0)` is instead how it ends; the offsets
    /// asked for then only ever increase by what the previous call returned.
    ///
    /// # Errors
    ///
    /// An I/O failure; the connection is aborted.
    fn read_at(&self, path: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
}

/// An in-memory provider for tests and tiny fixed images.
#[derive(Debug, Default, Clone)]
pub struct MemoryFiles {
    files: BTreeMap<String, Vec<u8>>,
}

impl MemoryFiles {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file at `url_path` (for example `/boot/a.efi`).
    pub fn insert(&mut self, url_path: &str, data: Vec<u8>) {
        self.files.insert(url_path.to_owned(), data);
    }
}

impl FileProvider for MemoryFiles {
    fn file_len(&self, path: &SafePath) -> io::Result<Option<u64>> {
        Ok(self.files.get(&path.to_url_path()).map(|d| d.len() as u64))
    }

    fn read_at(&self, path: &SafePath, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let data = self
            .files
            .get(&path.to_url_path())
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let Ok(off) = usize::try_from(offset) else {
            return Ok(0);
        };
        let Some(rest) = data.get(off..) else {
            return Ok(0);
        };
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}
