use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::error::Result;

pub struct Held {
    _file: File,
}

pub fn try_hold(path: &Path) -> Result<Option<Held>> {
    if let Some(parent) = path.parent() {
        crate::files::private_dir(parent)?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    // WARNING: flock is FFI; the lock lives exactly as long as this file handle stays open.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(locked.then_some(Held { _file: file }))
}

pub fn is_held(path: &Path) -> bool {
    path.exists() && matches!(try_hold(path), Ok(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_holder_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locks").join("tick.lock");
        assert!(!is_held(&path));
        let held = try_hold(&path).unwrap().unwrap();
        assert!(is_held(&path));
        assert!(try_hold(&path).unwrap().is_none());
        drop(held);
        assert!(!is_held(&path));
    }
}
