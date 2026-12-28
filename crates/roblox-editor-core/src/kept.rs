//! Results that one process keeps in a folder for later ones. A file is named by
//! everything its content depends on, so it never needs to be compared again.

use std::io::Read;
use std::path::{Path, PathBuf};
use crate::time::SystemTime;

/// The folder an environment variable names, if it names one.
pub fn folder(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// What `parse` makes of a kept file. One it refuses is removed.
pub fn load<T>(path: &Path, parse: impl FnOnce(Vec<u8>) -> Option<T>) -> Option<T> {
    load_bounded(path, usize::MAX, parse)
}

/// Like `load`, refusing oversized entries before parsing them.
pub fn load_bounded<T>(path: &Path, limit: usize, parse: impl FnOnce(Vec<u8>) -> Option<T>) -> Option<T> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    (&mut file).take((limit as u64).saturating_add(1)).read_to_end(&mut bytes).ok()?;
    let parsed = if bytes.len() <= limit { parse(bytes) } else { None };
    if parsed.is_some() {
        // (its last use, for `prune`; a file that can't say so only goes sooner)
        let _ = file.set_modified(SystemTime::now());
    } else {
        let _ = std::fs::remove_file(path);
    }
    parsed
}

/// Keeps a result. Another process may have kept the same one just now.
pub fn save(path: &Path, bytes: &[u8]) {
    if let Err(e) = crate::assets::link_whole_file(path, bytes) {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            eprintln!("kept files: {} not kept: {e}", path.display());
        }
    }
}

/// Above `limit` bytes the files unused for longest go, down to 3/4 of it.
pub fn prune(dir: &Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= limit {
        return;
    }
    files.sort();
    for (_, len, path) in files {
        if total <= limit / 4 * 3 {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

/// Whether the folder's disk still has `bytes` free for this user.
pub fn room(dir: &Path, bytes: u64) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: the path is NUL-terminated and `stat` is a plain struct the call fills.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        libc::statvfs(path.as_ptr(), &mut stat) == 0 && stat.f_bavail as u64 * stat.f_frsize as u64 >= bytes
    }
}
