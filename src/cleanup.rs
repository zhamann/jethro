use std::collections::HashSet;
use std::fs::DirEntry;
use std::path::{Path, PathBuf};

use chrono::{Duration, NaiveDateTime};

use crate::context::Context;
use crate::error::Result;
use crate::store::Started;
use crate::time;

pub fn delete_older_than(context: &Context, keep: Duration, in_use: &[Started]) {
    let Some(oldest) = context.now().checked_sub_signed(keep) else {
        return;
    };
    let oldest = oldest.with_timezone(&context.zone).naive_local();
    let in_use: HashSet<PathBuf> = in_use
        .iter()
        .flat_map(|run| [run.folder.clone(), run.log.with_extension("")])
        .collect();
    for kind in [context.runs(), context.logs()] {
        if let Err(error) = delete_in_each_job(&kind, oldest, &in_use) {
            eprintln!("Couldn't clean up {}: {error}", kind.display());
        }
    }
}

fn delete_in_each_job(kind: &Path, oldest: NaiveDateTime, in_use: &HashSet<PathBuf>) -> Result<()> {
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
            let run = name.split_once('.').map_or(name, |(run, _)| run);
            if time::named_at(name).is_some_and(|made| made < oldest)
                && !in_use.contains(&job.path().join(run))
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
