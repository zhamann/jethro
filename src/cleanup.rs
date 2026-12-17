use std::fs::DirEntry;
use std::path::Path;

use chrono::{Duration, NaiveDateTime};

use crate::context::Context;
use crate::error::Result;
use crate::time;

pub fn delete_older_than(context: &Context, keep: Duration) {
    let Some(oldest) = context.now().checked_sub_signed(keep) else {
        return;
    };
    let oldest = oldest.with_timezone(&context.zone).naive_local();
    for kind in [context.runs(), context.logs()] {
        if let Err(error) = delete_in_each_job(&kind, oldest) {
            eprintln!("Couldn't clean up {}: {error}", kind.display());
        }
    }
}

fn delete_in_each_job(kind: &Path, oldest: NaiveDateTime) -> Result<()> {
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
            let made = entry.file_name().to_str().and_then(time::named_at);
            if made.is_some_and(|made| made < oldest)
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
