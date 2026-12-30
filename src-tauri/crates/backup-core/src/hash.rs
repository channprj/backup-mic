use std::{fmt::Write as _, fs::File, io::Read, path::Path};

use sha2::{Digest, Sha256};

use crate::error::CoreError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDigest {
    pub size: u64,
    pub sha256: String,
}

pub const HASH_BUFFER_BYTES: usize = 1024 * 1024;

/// Opens a recording to be read once, from start to end, `HASH_BUFFER_BYTES` at a time. An uncached
/// file has no read-ahead to make smaller reads cheap.
pub(crate) fn open_uncached(path: &Path) -> Result<File, CoreError> {
    let file = File::open(path).map_err(CoreError::CopyFailed)?;
    bypass_cache(&file);
    Ok(file)
}

/// Keeps a recording out of the page cache. It is large and read once, so caching it only evicts
/// what other apps are using, and a copy read back must come from the disk to prove anything.
///
/// Best effort: a volume that refuses, such as a network share, still copies correctly.
pub(crate) fn bypass_cache(file: &File) {
    #[cfg(target_vendor = "apple")]
    let _ = rustix::fs::fcntl_nocache(file, true);
    #[cfg(not(target_vendor = "apple"))]
    let _ = file;
}

/// Keeps a recording that another process is about to read out of the page cache. `F_NOCACHE` covers
/// one descriptor, while this covers every reader for as long as the returned file is open.
pub fn hold_uncached(path: &Path) -> Result<File, CoreError> {
    let file = File::open(path).map_err(CoreError::CopyFailed)?;
    #[cfg(target_vendor = "apple")]
    let _ = rustix::fs::fcntl_global_nocache(&file, true);
    Ok(file)
}

pub fn hash_file(path: &Path) -> Result<FileDigest, CoreError> {
    hash_file_checked(path, |_| Ok(()))
}

/// Hashes a file, calling `on_bytes` after every chunk so a caller can report progress or stop.
pub fn hash_file_checked(
    path: &Path,
    on_bytes: impl FnMut(u64) -> Result<(), CoreError>,
) -> Result<FileDigest, CoreError> {
    hash_reader_checked(open_uncached(path)?, on_bytes)
}

pub fn hash_reader(
    reader: impl Read,
    mut on_bytes: impl FnMut(u64),
) -> Result<FileDigest, CoreError> {
    hash_reader_checked(reader, |bytes| {
        on_bytes(bytes);
        Ok(())
    })
}

pub fn hash_reader_checked(
    mut reader: impl Read,
    mut on_bytes: impl FnMut(u64) -> Result<(), CoreError>,
) -> Result<FileDigest, CoreError> {
    let mut hasher = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = vec![0_u8; HASH_BUFFER_BYTES];
    loop {
        let read = reader.read(&mut buffer).map_err(CoreError::CopyFailed)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        let read = u64::try_from(read).map_err(|_| CoreError::InvalidRequest)?;
        size = size.checked_add(read).ok_or(CoreError::InvalidRequest)?;
        on_bytes(read)?;
    }
    let mut sha256 = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(&mut sha256, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(FileDigest { size, sha256 })
}
