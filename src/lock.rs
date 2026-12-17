use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::error::Result;

pub struct Lock {
    _file: File,
}

impl Lock {
    pub fn take(path: &Path) -> Result<Option<Self>> {
        let mut file = open(path)?;
        if !try_lock(&file) {
            return Ok(None);
        }
        file.set_len(0)?;
        file.rewind()?;
        write!(file, "{}", std::process::id())?;
        Ok(Some(Self { _file: file }))
    }

    pub fn holder(path: &Path) -> Result<Option<libc::pid_t>> {
        if !path.exists() {
            return Ok(None);
        }
        let mut file = open(path)?;
        if try_lock(&file) {
            return Ok(None);
        }
        let mut pid = String::new();
        file.read_to_string(&mut pid)?;
        Ok(pid.trim().parse().ok())
    }
}

fn open(path: &Path) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

fn try_lock(file: &File) -> bool {
    // WARNING: the lock lives exactly as long as this file handle stays open.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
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
