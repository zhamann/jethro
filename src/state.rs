use std::path::PathBuf;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::config::Config;
use crate::context::Context;
use crate::error::{Error, Result};
use crate::folder::Folder;
use crate::job::{self, Found, Job};
use crate::time;

pub fn folders(conn: &Connection) -> Result<Vec<PathBuf>> {
    let mut statement = conn.prepare("SELECT path FROM folders ORDER BY id")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(PathBuf::from)
        .collect())
}

pub fn everything(config: &Config, conn: &Connection) -> Result<Vec<Found>> {
    job::discover(&folders(conn)?, config.timezone)
}

pub fn find(context: &Context, conn: &Connection, id: &str) -> Result<(Folder, Job)> {
    let config = context.config()?;
    for found in everything(&config, conn)? {
        if let Some(job) = found.jobs.iter().find(|job| job.id == id) {
            return Ok((found.folder.clone(), job.clone()));
        }
    }
    Err(Error::failed(format!(
        "No job has the id {id}. `jethro list` shows them all."
    )))
}

#[derive(Debug, Default, PartialEq)]
pub struct Switch {
    pub live: bool,
    pub live_since: Option<DateTime<Utc>>,
    pub schedule: Option<String>,
    pub schedule_since: Option<DateTime<Utc>>,
}

pub fn switch(conn: &Connection, id: &str) -> Result<Switch> {
    let row = conn
        .query_row(
            "SELECT live, live_since, schedule, schedule_since FROM jobs WHERE job = ?1",
            [id],
            |row| {
                Ok(Switch {
                    live: row.get::<_, i64>(0)? == 1,
                    live_since: row
                        .get::<_, Option<String>>(1)?
                        .as_deref()
                        .and_then(time::parse),
                    schedule: row.get(2)?,
                    schedule_since: row
                        .get::<_, Option<String>>(3)?
                        .as_deref()
                        .and_then(time::parse),
                })
            },
        )
        .optional()?;
    Ok(row.unwrap_or_default())
}

pub fn set_live(conn: &Connection, id: &str, live: bool, now: DateTime<Utc>) -> Result<()> {
    conn.execute(
        "INSERT INTO jobs (job) VALUES (?1) ON CONFLICT (job) DO NOTHING",
        [id],
    )?;
    if live {
        conn.execute(
            "UPDATE jobs SET live = 1, live_since = coalesce(live_since, ?2) WHERE job = ?1",
            params![id, time::stamp(now)],
        )?;
    } else {
        conn.execute(
            "UPDATE jobs SET live = 0, live_since = NULL WHERE job = ?1",
            [id],
        )?;
    }
    Ok(())
}

pub fn note_schedule(conn: &Connection, job: &Job, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    conn.execute(
        "INSERT INTO jobs (job) VALUES (?1) ON CONFLICT (job) DO NOTHING",
        [&job.id],
    )?;
    let current = switch(conn, &job.id)?;
    if current.schedule.as_deref() == Some(job.schedule_text.as_str())
        && let Some(since) = current.schedule_since
    {
        return Ok(since);
    }
    conn.execute(
        "UPDATE jobs SET schedule = ?2, schedule_since = ?3 WHERE job = ?1",
        params![job.id, job.schedule_text, time::stamp(now)],
    )?;
    Ok(now)
}
