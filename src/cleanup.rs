use std::fs::DirEntry;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::civil::DateTime;

use crate::context::Context;
use crate::error::Result;
use crate::time;

pub fn delete_older_than(context: &Context, keep: Duration, folders_in_use: &[PathBuf]) {
    let Ok(oldest) = context.now().checked_sub(keep) else {
        return;
    };
    let oldest = context.zone.to_datetime(oldest);
    for kind in [context.runs(), context.logs()] {
        if let Err(error) = delete_in_each_job(&kind, oldest, folders_in_use) {
            eprintln!("Couldn't clean up {}: {error}", kind.display());
        }
    }
}

fn delete_in_each_job(kind: &Path, oldest: DateTime, folders_in_use: &[PathBuf]) -> Result<()> {
    if !kind.is_dir() {
        return Ok(());
    }
    for job in std::fs::read_dir(kind)? {
        let job = job?;
        if !job.file_type()?.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(job.path())? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let run = Path::new(&job.file_name()).join(name.split('.').next().unwrap_or(name));
            if time::named_at(name).is_some_and(|made| made < oldest)
                && !folders_in_use.iter().any(|folder| folder.ends_with(&run))
                && let Err(error) = delete(&entry)
            {
                eprintln!("Couldn't delete {}: {error}.", entry.path().display());
            }
        }
    }
    Ok(())
}

fn delete(entry: &DirEntry) -> std::io::Result<()> {
    if entry.file_type()?.is_dir() {
        std::fs::remove_dir_all(entry.path())
    } else {
        std::fs::remove_file(entry.path())
    }
}
