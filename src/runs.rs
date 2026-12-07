use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::time;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    NoChange,
    Waiting,
    NeedsYou,
    Failed,
}

impl Status {
    pub const NAMES: [&'static str; 5] = ["ok", "no_change", "waiting", "needs_you", "failed"];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NoChange => "no_change",
            Self::Waiting => "waiting",
            Self::NeedsYou => "needs_you",
            Self::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Ok,
            Self::NoChange,
            Self::Waiting,
            Self::NeedsYou,
            Self::Failed,
        ]
        .into_iter()
        .find(|status| status.name() == text)
    }
}

#[derive(Clone, Debug)]
pub struct Run {
    pub id: i64,
    pub job: String,
    pub slot: Option<DateTime<Utc>>,
    pub state: String,
    pub app: String,
    pub model: Option<String>,
    pub live: bool,
    pub folder: PathBuf,
    pub job_sha256: String,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i64>,
    pub usage: Option<Value>,
    pub log: Option<PathBuf>,
    pub status: Option<Status>,
    pub summary: Option<String>,
    pub outputs: Vec<String>,
    pub recorded_at: Option<DateTime<Utc>>,
}

const COLUMNS: &str = "id, job, slot, state, app, model, live, folder, job_sha256, queued_at, started_at, finished_at, exit_code, usage, log, status, summary, outputs, recorded_at";

fn from_row(row: &rusqlite::Row) -> rusqlite::Result<Run> {
    let when = |index: usize| -> rusqlite::Result<Option<DateTime<Utc>>> {
        Ok(row
            .get::<_, Option<String>>(index)?
            .as_deref()
            .and_then(time::parse))
    };
    Ok(Run {
        id: row.get(0)?,
        job: row.get(1)?,
        slot: when(2)?,
        state: row.get(3)?,
        app: row.get(4)?,
        model: row.get(5)?,
        live: row.get::<_, i64>(6)? == 1,
        folder: PathBuf::from(row.get::<_, String>(7)?),
        job_sha256: row.get(8)?,
        queued_at: when(9)?.unwrap_or_default(),
        started_at: when(10)?,
        finished_at: when(11)?,
        exit_code: row.get(12)?,
        usage: row
            .get::<_, Option<String>>(13)?
            .and_then(|text| serde_json::from_str(&text).ok()),
        log: row.get::<_, Option<String>>(14)?.map(PathBuf::from),
        status: row
            .get::<_, Option<String>>(15)?
            .as_deref()
            .and_then(Status::parse),
        summary: row.get(16)?,
        outputs: serde_json::from_str(&row.get::<_, String>(17)?).unwrap_or_default(),
        recorded_at: when(18)?,
    })
}

impl Run {
    pub fn view(&self, zone: chrono_tz::Tz) -> Value {
        let local = |at: Option<DateTime<Utc>>| at.map(|at| time::local(at, zone));
        json!({
            "run": self.id,
            "job": self.job,
            "state": self.state,
            "app": self.app,
            "model": self.model,
            "live": self.live,
            "job_sha256": self.job_sha256,
            "slot": local(self.slot),
            "queued": local(Some(self.queued_at)),
            "started": local(self.started_at),
            "finished": local(self.finished_at),
            "exit_code": self.exit_code,
            "status": self.status.map(Status::name),
            "summary": self.summary,
            "outputs": self.outputs,
            "usage": self.usage,
            "folder": self.folder.display().to_string(),
            "log": self.log.as_ref().map(|log| log.display().to_string()),
        })
    }
}

pub struct NewRun<'a> {
    pub job: &'a str,
    pub slot: Option<DateTime<Utc>>,
    pub app: &'a str,
    pub model: Option<&'a str>,
    pub live: bool,
    pub folder: &'a Path,
    pub job_sha256: &'a str,
    pub now: DateTime<Utc>,
}

pub fn queue(conn: &Connection, new: &NewRun) -> Result<Option<i64>> {
    let inserted = conn.execute(
        "INSERT INTO runs (job, slot, state, app, model, live, folder, job_sha256, queued_at)
         VALUES (?1, ?2, 'queued', ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (job, slot) DO NOTHING",
        params![
            new.job,
            new.slot.map(time::stamp),
            new.app,
            new.model,
            i64::from(new.live),
            new.folder.display().to_string(),
            new.job_sha256,
            time::stamp(new.now),
        ],
    )?;
    Ok((inserted == 1).then(|| conn.last_insert_rowid()))
}

pub fn get(conn: &Connection, id: i64) -> Result<Run> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM runs WHERE id = ?1"),
        [id],
        from_row,
    )
    .optional()?
    .ok_or_else(|| Error::failed(format!("There's no run {id}.")))
}

pub fn by_folder(conn: &Connection, folder: &Path) -> Result<Run> {
    let resolved = folder.canonicalize().unwrap_or(folder.to_path_buf());
    let candidates = [folder.display().to_string(), resolved.display().to_string()];
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM runs WHERE folder IN (?1, ?2) ORDER BY id DESC LIMIT 1"),
        params![candidates[0], candidates[1]],
        from_row,
    )
    .optional()?
    .ok_or_else(|| Error::failed(format!("No run has the folder {}.", folder.display())))
}

pub fn select(
    conn: &Connection,
    condition: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<Run>> {
    let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM runs WHERE {condition}"))?;
    let rows = statement.query_map(values, from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn latest(conn: &Connection, job: &str) -> Result<Option<Run>> {
    Ok(select(conn, "job = ?1 ORDER BY id DESC LIMIT 1", [job])?.pop())
}

pub fn start(conn: &Connection, id: i64, log: &Path, now: DateTime<Utc>) -> Result<()> {
    conn.execute(
        "UPDATE runs SET state = 'running', started_at = ?2, log = ?3 WHERE id = ?1",
        params![id, time::stamp(now), log.display().to_string()],
    )?;
    Ok(())
}

pub fn set_prompt(conn: &Connection, id: i64, text: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO prompts (run_id, text) VALUES (?1, ?2) ON CONFLICT (run_id) DO UPDATE SET text = excluded.text",
        params![id, text],
    )?;
    Ok(())
}

pub fn prompt(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT text FROM prompts WHERE run_id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?)
}

pub fn finish(
    conn: &Connection,
    id: i64,
    code: Option<i32>,
    usage: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<()> {
    conn.execute(
        "UPDATE runs SET state = 'finished', finished_at = ?2, exit_code = ?3, usage = coalesce(?4, usage) WHERE id = ?1",
        params![id, time::stamp(now), code, usage.map(Value::to_string)],
    )?;
    Ok(())
}

pub fn record(
    conn: &Connection,
    id: i64,
    status: Status,
    summary: &str,
    outputs: &[String],
    now: DateTime<Utc>,
) -> Result<()> {
    let summary = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if summary.is_empty() || summary.chars().count() > 500 {
        return Err(Error::usage("Give a summary of 1 to 500 characters."));
    }
    conn.execute(
        "UPDATE runs SET status = ?2, summary = ?3, outputs = ?4, recorded_at = ?5 WHERE id = ?1",
        params![
            id,
            status.name(),
            summary,
            serde_json::to_string(outputs)?,
            time::stamp(now)
        ],
    )?;
    Ok(())
}

pub fn record_if_silent(
    conn: &Connection,
    id: i64,
    status: Status,
    summary: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    if get(conn, id)?.status.is_none() {
        record(conn, id, status, summary, &[], now)?;
    }
    Ok(())
}
