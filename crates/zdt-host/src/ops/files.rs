//! Reading, writing, and moving files.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::error::HostError;
use crate::request::{ReadFile, Stamp, Stat};

/// When `metadata` says the file was last written, in milliseconds since the epoch.
fn mtime_ms(metadata: &std::fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|when| when.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis() as u64)
}

/// Reads `path`, the first `limit` bytes of it when given.
///
/// A file past [`zdt_core::fs::MAX_FILE_BYTES`] is refused whole, as opening it would be; a
/// limited read of one is still answered, because a preview of the head costs nothing.
pub fn read(path: &Path, limit: Option<u64>) -> Result<ReadFile, HostError> {
    let metadata = std::fs::metadata(path).map_err(|error| HostError::io(path, &error))?;
    let len = metadata.len();
    if limit.is_none() && len > zdt_core::fs::MAX_FILE_BYTES {
        return Err(HostError::NotText(path.to_path_buf()));
    }
    let bytes = match limit {
        Some(limit) => {
            let file = std::fs::File::open(path).map_err(|error| HostError::io(path, &error))?;
            let mut bytes = Vec::with_capacity(limit.min(len) as usize);
            file.take(limit)
                .read_to_end(&mut bytes)
                .map_err(|error| HostError::io(path, &error))?;
            bytes
        }
        None => std::fs::read(path).map_err(|error| HostError::io(path, &error))?,
    };
    Ok(ReadFile {
        bytes: bytes.into(),
        mtime_ms: mtime_ms(&metadata),
        len,
    })
}

/// Writes `bytes` to `path`, atomically.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), HostError> {
    zdt_core::fs::save_bytes(path, bytes).map_err(HostError::from)
}

/// What is at `path`, or nothing.
pub fn stat(path: &Path) -> Result<Option<Stat>, HostError> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(Some(Stat {
            directory: metadata.is_dir(),
            len: metadata.len(),
            mtime_ms: mtime_ms(&metadata),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(HostError::io(path, &error)),
    }
}

/// A file's fingerprint. A file that is not there is a stamp that says so.
pub fn stamp(path: &Path) -> Stamp {
    let Ok(bytes) = std::fs::read(path) else {
        return Stamp::default();
    };
    let mtime_ms = std::fs::metadata(path)
        .as_ref()
        .map(mtime_ms)
        .unwrap_or_default();
    Stamp {
        exists: true,
        len: bytes.len() as u64,
        mtime_ms,
        hash: zdt_core::state::stable_hash(&bytes),
    }
}

/// The same, from bytes already read.
#[must_use]
pub fn stamp_of(bytes: &[u8], mtime_ms: u64) -> Stamp {
    Stamp {
        exists: true,
        len: bytes.len() as u64,
        mtime_ms,
        hash: zdt_core::state::stable_hash(bytes),
    }
}

pub fn create(path: &Path, directory: bool) -> Result<PathBuf, HostError> {
    zdt_core::paths::create(path, directory).map_err(|error| HostError::io(path, &error))
}

pub fn remove(path: &Path) -> Result<(), HostError> {
    zdt_core::paths::remove(path).map_err(|error| HostError::io(path, &error))
}

pub fn rename(from: &Path, to: &Path) -> Result<(), HostError> {
    zdt_core::paths::rename(from, to).map_err(|error| HostError::io(to, &error))
}

pub fn copy(from: &Path, to: &Path) -> Result<(), HostError> {
    zdt_core::paths::copy(from, to).map_err(|error| HostError::io(to, &error))
}

#[must_use]
pub fn free_name(path: &Path) -> PathBuf {
    zdt_core::paths::free_name(path)
}

pub fn make_dirs(path: &Path) -> Result<(), HostError> {
    std::fs::create_dir_all(path).map_err(|error| HostError::io(path, &error))
}
