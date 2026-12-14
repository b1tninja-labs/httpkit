//! The only way the server reaches file content.

use std::collections::BTreeMap;
use std::io;

use crate::sandbox::SafePath;

/// A source of files. Implementations own containment: [`SafePath`] has no traversal in it, but a
/// provider backed by a directory must still refuse symlinks that leave the root.
pub trait FileProvider {
    /// The length of the file at `path`, or `Ok(None)` when there is no such file (404).
    ///
    /// # Errors
    ///
    /// An I/O failure; the server answers 500 and closes.
    fn file_len(&self, path: &SafePath) -> io::Result<Option<u64>>;

    /// Reads up to `buf.len()` bytes starting at `offset`. Returning `Ok(0)` for an offset below
    /// the length reported by [`FileProvider::file_len`] is an error condition (the file shrank):
    /// the server aborts the connection because the `Content-Length` is already promised.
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
