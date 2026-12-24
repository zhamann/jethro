use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::apps::{App, Reply};
use crate::error::{Error, Result};
use crate::time;

const OLDEST: i64 = 3;
const MIGRATIONS: [&str; 2] = [
    include_str!("../migrations/0003-schema.sql"),
    include_str!("../migrations/0004-limit-resets.sql"),
];
const RUN: &str =
    "SELECT id, job, due_at, started_at, finished_at, folder, log, result, summary FROM runs";

pub struct Store {
    conn: Connection,
}

pub struct Settings {
    pub jobs_file: PathBuf,
    pub every_minutes: u32,
    pub is_on: bool,
    pub checked_at: DateTime<Utc>,
    pub on_failure: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Failed,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
        }
    }
}

pub struct Run {
    pub id: i64,
    pub job: String,
    pub due: Option<DateTime<Utc>>,
    pub started: Option<Started>,
    pub finished: Option<Finished>,
}

pub struct Started {
    pub at: DateTime<Utc>,
    pub folder: PathBuf,
    pub log: PathBuf,
}

pub struct Finished {
    pub at: DateTime<Utc>,
    pub outcome: Outcome,
    pub summary: String,
}

pub struct Agent {
    pub app: String,
    pub model: Option<String>,
    pub tokens: Tokens,
}

pub struct Usage {
    pub job: String,
    pub model: String,
    pub runs: i64,
    pub tokens: Tokens,
}

pub struct Tokens {
    pub input: i64,
    pub cached: i64,
    pub output: i64,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(30))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let file = path.display();
        if (1..OLDEST).contains(&version) {
            return Err(Error::failed(format!(
                "{file} was made by Jethro 0.3 or earlier, which this version can't read. Move it somewhere else to start a new one."
            )));
        }
        let mut newest = 0;
        for (number, migration) in (OLDEST..).zip(MIGRATIONS) {
            if number > version {
                tx.execute_batch(migration)?;
                tx.pragma_update(None, "user_version", number)?;
            }
            newest = number;
        }
        if version > newest {
            return Err(Error::failed(format!(
                "{file} was made by a newer version of Jethro. Update Jethro to use it."
            )));
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    pub fn settings(&self) -> Result<Option<Settings>> {
        Ok(self
            .conn
            .query_row(
                "SELECT jobs_file, every_minutes, is_on, checked_at, on_failure FROM settings",
                [],
                |row| {
                    Ok(Settings {
                        jobs_file: PathBuf::from(row.get::<_, String>(0)?),
                        every_minutes: row.get(1)?,
                        is_on: row.get(2)?,
                        checked_at: moment(row, 3)?.unwrap_or_default(),
                        on_failure: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn install(
        &self,
        jobs_file: &Path,
        every_minutes: u32,
        on_failure: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (id, jobs_file, every_minutes, is_on, checked_at, on_failure)
             VALUES (1, ?1, ?2, 1, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET jobs_file = excluded.jobs_file,
               every_minutes = excluded.every_minutes, is_on = 1, checked_at = excluded.checked_at,
               on_failure = excluded.on_failure, is_broken = 0",
            params![
                jobs_file.display().to_string(),
                every_minutes,
                time::stamp(now),
                on_failure
            ],
        )?;
        Ok(())
    }

    pub fn jobs_file_works(&self, on_failure: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE settings SET on_failure = ?1, is_broken = 0",
            [on_failure],
        )?;
        Ok(())
    }

    pub fn jobs_file_just_broke(&self) -> Result<bool> {
        let changed = self
            .conn
            .execute("UPDATE settings SET is_broken = 1 WHERE is_broken = 0", [])?;
        Ok(changed > 0)
    }

    pub fn turn_off(&self) -> Result<()> {
        self.conn.execute("UPDATE settings SET is_on = 0", [])?;
        Ok(())
    }

    pub fn record_due(
        &mut self,
        due: &[(DateTime<Utc>, String)],
        now: DateTime<Utc>,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (at, job) in due {
            tx.execute(
                "INSERT INTO runs (job, due_at) SELECT ?1, ?2
                 WHERE NOT EXISTS (
                   SELECT 1 FROM runs WHERE job = ?1 AND due_at IS NOT NULL AND started_at IS NULL
                 )
                 ON CONFLICT (job, due_at) DO NOTHING",
                params![job, time::stamp(*at)],
            )?;
        }
        tx.execute("UPDATE settings SET checked_at = ?1", [time::stamp(now)])?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_by_hand(&self, job: &str) -> Result<Run> {
        self.conn
            .execute("INSERT INTO runs (job) VALUES (?1)", [job])?;
        self.run(self.conn.last_insert_rowid())
    }

    pub fn start(&self, run: i64, started: &Started) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET started_at = ?2, folder = ?3, log = ?4 WHERE id = ?1",
            params![
                run,
                time::stamp(started.at),
                started.folder.display().to_string(),
                started.log.display().to_string()
            ],
        )?;
        Ok(())
    }

    pub fn finish(&self, run: i64, finished: &Finished) -> Result<()> {
        self.conn.execute(
            "UPDATE runs SET finished_at = ?2, result = ?3, summary = ?4 WHERE id = ?1",
            params![
                run,
                time::stamp(finished.at),
                finished.outcome.name(),
                finished.summary
            ],
        )?;
        Ok(())
    }

    pub fn first_limit_reset(&self, run: i64) -> Result<Option<DateTime<Utc>>> {
        Ok(self.conn.query_row(
            "SELECT min(limit_resets_at) FROM agents WHERE run_id = ?1",
            [run],
            |row| moment(row, 0),
        )?)
    }

    pub fn run_again(&self, job: &str, at: DateTime<Utc>) -> Result<()> {
        let at = time::stamp(at);
        let postponed = self.conn.execute(
            "UPDATE runs SET due_at = ?2
             WHERE job = ?1 AND due_at IS NOT NULL AND started_at IS NULL",
            params![job, at],
        )?;
        if postponed == 0 {
            self.conn.execute(
                "INSERT INTO runs (job, due_at) VALUES (?1, ?2)",
                params![job, at],
            )?;
        }
        Ok(())
    }

    pub fn forget(&self, run: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM runs WHERE id = ?1 AND started_at IS NULL",
            [run],
        )?;
        Ok(())
    }

    pub fn run(&self, id: i64) -> Result<Run> {
        Ok(self
            .conn
            .query_row(&format!("{RUN} WHERE id = ?1"), [id], read_run)?)
    }

    pub fn run_in(&self, folder: &Path) -> Result<Option<Run>> {
        Ok(self
            .conn
            .query_row(
                &format!("{RUN} WHERE folder = ?1"),
                [folder.display().to_string()],
                read_run,
            )
            .optional()?)
    }

    pub fn unfinished(&self) -> Result<Vec<Run>> {
        self.runs("WHERE finished_at IS NULL ORDER BY due_at, id", [])
    }

    pub fn last_started(&self, job: &str) -> Result<Option<Run>> {
        let latest = self.runs(
            "WHERE job = ?1 AND started_at IS NOT NULL ORDER BY id DESC LIMIT 1",
            [job],
        )?;
        Ok(latest.into_iter().next())
    }

    pub fn history(&self, job: &str, most: u32) -> Result<Vec<Run>> {
        self.runs(
            "WHERE job = ?1 ORDER BY id DESC LIMIT ?2",
            params![job, most],
        )
    }

    fn runs(&self, rest: &str, values: impl rusqlite::Params) -> Result<Vec<Run>> {
        let mut statement = self.conn.prepare(&format!("{RUN} {rest}"))?;
        let rows = statement.query_map(values, read_run)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn start_agent(&self, run: i64, app: App, session: Option<&str>) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO agents (run_id, app, session) VALUES (?1, ?2, ?3)",
            params![run, app.name(), session],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_agent(
        &self,
        agent: i64,
        model: Option<&str>,
        reply: &Reply,
        limit_resets: Option<DateTime<Utc>>,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE agents SET model = ?2, conversation = ?3, input_tokens = ?4, cached_tokens = ?5,
               output_tokens = ?6, limit_resets_at = ?7 WHERE id = ?1",
            params![
                agent,
                model,
                reply.conversation,
                reply.input_tokens,
                reply.cached_tokens,
                reply.output_tokens,
                limit_resets.map(time::stamp)
            ],
        )?;
        Ok(())
    }

    pub fn conversation(&self, run: i64, app: App, session: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT conversation FROM agents
                 WHERE run_id = ?1 AND app = ?2 AND session = ?3 AND conversation IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                params![run, app.name(), session],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn agents(&self, run: i64) -> Result<Vec<Agent>> {
        let mut statement = self.conn.prepare(
            "SELECT app, model, sum(input_tokens), sum(cached_tokens), sum(output_tokens) FROM agents
             WHERE run_id = ?1 GROUP BY app, model ORDER BY min(id)",
        )?;
        let rows = statement.query_map([run], |row| {
            Ok(Agent {
                app: row.get(0)?,
                model: row.get(1)?,
                tokens: tokens(row, 2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn usage(&self, since: DateTime<Utc>) -> Result<Vec<Usage>> {
        let mut statement = self.conn.prepare(
            "SELECT job, coalesce(model, app), count(DISTINCT runs.id),
               sum(input_tokens), sum(cached_tokens), sum(output_tokens)
             FROM agents JOIN runs ON runs.id = agents.run_id
             WHERE started_at >= ?1
             GROUP BY 1, 2 ORDER BY sum(input_tokens + output_tokens) DESC, 1, 2",
        )?;
        let rows = statement.query_map([time::stamp(since)], |row| {
            Ok(Usage {
                job: row.get(0)?,
                model: row.get(1)?,
                runs: row.get(2)?,
                tokens: tokens(row, 3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn tokens(row: &Row, first: usize) -> rusqlite::Result<Tokens> {
    Ok(Tokens {
        input: row.get(first)?,
        cached: row.get(first + 1)?,
        output: row.get(first + 2)?,
    })
}

fn moment(row: &Row, column: usize) -> rusqlite::Result<Option<DateTime<Utc>>> {
    Ok(row
        .get::<_, Option<String>>(column)?
        .as_deref()
        .and_then(time::parse))
}

fn read_run(row: &Row) -> rusqlite::Result<Run> {
    let path = |column: usize| -> rusqlite::Result<PathBuf> {
        Ok(PathBuf::from(row.get::<_, String>(column)?))
    };
    let started = match moment(row, 3)? {
        Some(at) => Some(Started {
            at,
            folder: path(5)?,
            log: path(6)?,
        }),
        None => None,
    };
    let finished = match moment(row, 4)? {
        Some(at) => Some(Finished {
            at,
            outcome: if row.get::<_, String>(7)? == "ok" {
                Outcome::Ok
            } else {
                Outcome::Failed
            },
            summary: row.get(8)?,
        }),
        None => None,
    };
    Ok(Run {
        id: row.get(0)?,
        job: row.get(1)?,
        due: moment(row, 2)?,
        started,
        finished,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upgrade_keeps_the_runs_already_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jethro.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(MIGRATIONS[0]).unwrap();
        old.execute_batch(
            "INSERT INTO runs (job, started_at, finished_at, folder, log, result, summary)
             VALUES ('brief', '2026-01-05T00:00:00Z', '2026-01-05T00:01:00Z', '/f', '/l', 'ok', 'Fine');
             INSERT INTO agents (run_id, app) VALUES (1, 'claude');
             PRAGMA user_version = 3;",
        )
        .unwrap();
        for _ in 0..2 {
            let store = Store::open(&path).unwrap();
            let run = store.last_started("brief").unwrap().unwrap();
            assert_eq!(run.finished.unwrap().summary, "Fine");
            assert_eq!(store.first_limit_reset(run.id).unwrap(), None);
        }
    }

    #[test]
    fn refuses_a_database_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jethro.db");
        Store::open(&path).unwrap();
        assert!(Store::open(&path).is_ok());
        for (version, why) in [(1, "0.3 or earlier"), (1000, "newer version")] {
            Connection::open(&path)
                .unwrap()
                .pragma_update(None, "user_version", version)
                .unwrap();
            let error = Store::open(&path).err().unwrap().to_string();
            assert!(error.contains(why), "{error}");
        }
    }
}
