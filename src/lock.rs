use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::error::Result;

pub struct Lock {
    file: File,
}

impl Lock {
    pub fn take(path: &Path) -> Result<Option<Self>> {
        let Ok(mut lock) = Self::try_on(open(path)?) else {
            return Ok(None);
        };
        lock.file.set_len(0)?;
        lock.file.rewind()?;
        write!(lock.file, "{}", std::process::id())?;
        Ok(Some(lock))
    }

    pub fn holder(path: &Path) -> Result<Option<libc::pid_t>> {
        if !path.exists() {
            return Ok(None);
        }
        let Err(mut file) = Self::try_on(open(path)?) else {
            return Ok(None);
        };
        let mut pid = String::new();
        file.read_to_string(&mut pid)?;
        Ok(pid.trim().parse().ok())
    }

    fn try_on(file: File) -> std::result::Result<Self, File> {
        // WARNING: flock is unsafe only because it is FFI; the descriptor is open for the call.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            Ok(Self { file })
        } else {
            Err(file)
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // WARNING: closing isn't enough, since a child caught between fork and exec still holds a copy.
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn open(path: &Path) -> Result<File> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_holder_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        assert_eq!(Lock::holder(&path).unwrap(), None);
        let held = Lock::take(&path).unwrap().unwrap();
        assert!(Lock::take(&path).unwrap().is_none());
        assert_eq!(
            Lock::holder(&path).unwrap(),
            libc::pid_t::try_from(std::process::id()).ok()
        );
        drop(held);
        assert_eq!(Lock::holder(&path).unwrap(), None);
    }
}
