use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::types::{FromSql, FromSqlResult, ValueRef};
use rusqlite::{
    Connection, OptionalExtension, Params, Row, Transaction, TransactionBehavior, params,
};

use crate::apps::Reply;
use crate::error::{Error, Result};

const OLDEST: i64 = 3;
const MIGRATIONS: [&str; 2] = [
    include_str!("../migrations/0003-schema.sql"),
    include_str!("../migrations/0004-limit-resets.sql"),
];
const RUN: &str =
    "SELECT id, job, due_at, started_at, finished_at, folder, log, result, summary FROM runs";
const TIMES: &str = "
    SELECT 'The schedule has a last check', checked_at FROM settings
    UNION ALL
    SELECT job || ': run ' || id || ' has a due time', due_at
      FROM runs WHERE due_at IS NOT NULL
    UNION ALL
    SELECT job || ': run ' || id || ' has a start time', started_at
      FROM runs WHERE started_at IS NOT NULL
    UNION ALL
    SELECT job || ': run ' || id || ' has an end time', finished_at
      FROM runs WHERE finished_at IS NOT NULL
    UNION ALL
    SELECT job || ': run ' || run_id || ' has a limit reset time', limit_resets_at
      FROM agents JOIN runs ON runs.id = run_id WHERE limit_resets_at IS NOT NULL";

pub enum Time {
    At(Timestamp),
    Unreadable(String),
}

impl Time {
    pub fn known(&self) -> Option<Timestamp> {
        match self {
            Self::At(at) => Some(*at),
            Self::Unreadable(_) => None,
        }
    }
}

impl FromSql for Time {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = String::from_utf8_lossy(value.as_bytes()?).into_owned();
        Ok(text.parse().map_or(Self::Unreadable(text), Self::At))
    }
}

pub struct Store {
    conn: Connection,
}

pub struct Settings {
    pub jobs_file: PathBuf,
    pub every_minutes: u32,
    pub is_on: bool,
    pub checked_at: Time,
    pub on_failure: Option<String>,
}

pub struct Waiting {
    pub id: i64,
    pub job: String,
    pub due: Timestamp,
}

pub struct Run {
    pub id: i64,
    pub job: String,
    pub due: Option<Time>,
    pub state: State,
}

impl Run {
    fn times(&self) -> impl Iterator<Item = &Time> {
        let (started, finished) = match &self.state {
            State::Waiting => (None, None),
            State::Started(started) => (Some(&started.at), None),
            State::Finished(started, finished) => (Some(&started.at), Some(&finished.at)),
        };
        [started, self.due.as_ref(), finished].into_iter().flatten()
    }
}

pub enum State {
    Waiting,
    Started(Started),
    Finished(Started, Finished),
}

pub struct Started {
    pub at: Time,
    pub folder: PathBuf,
    pub log: PathBuf,
}

pub struct Finished {
    pub at: Time,
    pub outcome: Outcome,
    pub summary: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Outcome {
    Ok,
    Failed,
    HitLimit,
    Stopped,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed | Self::HitLimit | Self::Stopped => "failed",
        }
    }
}

pub struct Usage {
    pub job: String,
    pub model: String,
    pub runs: i64,
    pub tokens: Tokens,
}

#[derive(Debug, Default, PartialEq)]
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
        self.first(
            "SELECT jobs_file, every_minutes, is_on, checked_at, on_failure FROM settings",
            [],
            |row| {
                Ok(Settings {
                    jobs_file: row.get::<_, String>(0)?.into(),
                    every_minutes: row.get(1)?,
                    is_on: row.get(2)?,
                    checked_at: row.get(3)?,
                    on_failure: row.get(4)?,
                })
            },
        )
    }

    pub fn install(
        &self,
        jobs_file: &Path,
        every_minutes: u32,
        on_failure: Option<&str>,
        now: Timestamp,
    ) -> Result<()> {
        self.write(
            "INSERT INTO settings (id, jobs_file, every_minutes, is_on, checked_at, on_failure)
             VALUES (1, ?1, ?2, 1, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET jobs_file = excluded.jobs_file,
               every_minutes = excluded.every_minutes, is_on = 1, checked_at = excluded.checked_at,
               on_failure = excluded.on_failure, is_broken = 0",
            params![text(jobs_file), every_minutes, now, on_failure],
        )
    }

    pub fn jobs_file_works(&self, on_failure: Option<&str>) -> Result<()> {
        self.write(
            "UPDATE settings SET on_failure = ?1, is_broken = 0",
            [on_failure],
        )
    }

    pub fn jobs_file_just_broke(&self) -> Result<bool> {
        let changed = self
            .conn
            .execute("UPDATE settings SET is_broken = 1 WHERE is_broken = 0", [])?;
        Ok(changed > 0)
    }

    pub fn turn_off(&self) -> Result<()> {
        self.write("UPDATE settings SET is_on = 0", [])
    }

    pub fn record_due(&self, due: &[(Timestamp, &str)], now: Timestamp) -> Result<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        for (at, job) in due {
            if self.next_due(job)?.is_none() {
                tx.execute(
                    "INSERT INTO runs (job, due_at) VALUES (?1, ?2)
                     ON CONFLICT (job, due_at) DO NOTHING",
                    params![job, at],
                )?;
            }
        }
        tx.execute("UPDATE settings SET checked_at = ?1", [now])?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_by_hand(&self, job: &str) -> Result<i64> {
        self.write("INSERT INTO runs (job) VALUES (?1)", [job])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn start(&self, run: i64, started: &Started) -> Result<()> {
        self.write(
            "UPDATE runs SET started_at = ?2, folder = ?3, log = ?4 WHERE id = ?1",
            params![
                run,
                started.at.known(),
                text(&started.folder),
                text(&started.log)
            ],
        )
    }

    pub fn finish(&self, run: i64, finished: &Finished) -> Result<()> {
        self.write(
            "UPDATE runs SET finished_at = ?2, result = ?3, summary = ?4 WHERE id = ?1",
            params![
                run,
                finished.at.known(),
                finished.outcome.name(),
                finished.summary
            ],
        )
    }

    pub fn first_limit_reset(&self, run: i64) -> Result<Option<Timestamp>> {
        let resets = self.rows(
            "SELECT limit_resets_at FROM agents WHERE run_id = ?1 AND limit_resets_at IS NOT NULL",
            [run],
            |row| row.get::<_, Time>(0),
        )?;
        Ok(resets.iter().filter_map(Time::known).min())
    }

    pub fn run_again(&self, job: &str, at: Timestamp) -> Result<()> {
        match self.waiting()?.iter().find(|run| run.job == job) {
            Some(run) => self.write(
                "UPDATE runs SET due_at = ?2 WHERE id = ?1",
                params![run.id, at],
            ),
            None => self.write(
                "INSERT INTO runs (job, due_at) VALUES (?1, ?2)",
                params![job, at],
            ),
        }
    }

    pub fn forget(&self, run: i64) -> Result<()> {
        self.write(
            "DELETE FROM runs WHERE id = ?1 AND started_at IS NULL",
            [run],
        )
    }

    pub fn forget_waiting(&self) -> Result<()> {
        self.write("DELETE FROM runs WHERE started_at IS NULL", [])
    }

    pub fn run(&self, id: i64) -> Result<Option<Run>> {
        self.first_run("WHERE id = ?1", [id])
    }

    pub fn running_in(&self, folder: &Path) -> Result<Option<Run>> {
        self.first_run("WHERE folder = ?1 AND finished_at IS NULL", [text(folder)])
    }

    pub fn last_started(&self, job: &str) -> Result<Option<Run>> {
        self.first_run(
            "WHERE job = ?1 AND started_at IS NOT NULL ORDER BY id DESC LIMIT 1",
            [job],
        )
    }

    pub fn next_due(&self, job: &str) -> Result<Option<Timestamp>> {
        let waiting = self.waiting()?.into_iter();
        Ok(waiting
            .filter(|run| run.job == job)
            .map(|run| run.due)
            .max())
    }

    pub fn waiting(&self) -> Result<Vec<Waiting>> {
        let mut waiting: Vec<Waiting> = self
            .runs("WHERE due_at IS NOT NULL AND started_at IS NULL", [])?
            .into_iter()
            .filter_map(|run| {
                Some(Waiting {
                    due: run.due?.known()?,
                    id: run.id,
                    job: run.job,
                })
            })
            .collect();
        waiting.sort_by_key(|run| (run.due, run.id));
        Ok(waiting)
    }

    pub fn unfinished(&self) -> Result<Vec<Run>> {
        let mut runs = self.runs(
            "WHERE finished_at IS NULL AND (started_at IS NOT NULL OR due_at IS NULL)
             ORDER BY due_at, id",
            [],
        )?;
        runs.retain(|run| run.times().all(|time| time.known().is_some()));
        Ok(runs)
    }

    pub fn last_known(&self, job: &str) -> Result<Option<Timestamp>> {
        let runs = self.runs(
            "WHERE job = ?1 AND started_at IS NOT NULL ORDER BY id DESC",
            [job],
        )?;
        Ok(runs.iter().flat_map(Run::times).find_map(Time::known))
    }

    pub fn unreadable_times(&self) -> Result<Vec<String>> {
        let times = self.rows(TIMES, [], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
        Ok(times
            .into_iter()
            .filter_map(|(whose, time)| match time {
                Time::At(_) => None,
                Time::Unreadable(text) => Some(format!("{whose} that can't be read, `{text}`.")),
            })
            .collect())
    }

    pub fn folders_in_use(&self) -> Result<Vec<PathBuf>> {
        self.rows(
            "SELECT folder FROM runs WHERE started_at IS NOT NULL AND finished_at IS NULL",
            [],
            |row| Ok(row.get::<_, String>(0)?.into()),
        )
    }

    pub fn history(&self, job: &str, most: u32) -> Result<Vec<Run>> {
        self.runs(
            "WHERE job = ?1 ORDER BY id DESC LIMIT ?2",
            params![job, most],
        )
    }

    fn runs(&self, rest: &str, values: impl Params) -> Result<Vec<Run>> {
        self.rows(&format!("{RUN} {rest}"), values, read_run)
    }

    fn first_run(&self, rest: &str, values: impl Params) -> Result<Option<Run>> {
        self.first(&format!("{RUN} {rest}"), values, read_run)
    }

    fn first<T>(
        &self,
        sql: &str,
        values: impl Params,
        read: fn(&Row) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        Ok(self.conn.query_row(sql, values, read).optional()?)
    }

    fn rows<T>(
        &self,
        sql: &str,
        values: impl Params,
        read: fn(&Row) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self.conn.prepare(sql)?;
        let rows = statement.query_map(values, read)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn write(&self, sql: &str, values: impl Params) -> Result<()> {
        self.conn.execute(sql, values)?;
        Ok(())
    }

    pub fn start_agent(&self, run: i64, app: &str, session: Option<&str>) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO agents (run_id, app, session) VALUES (?1, ?2, ?3)",
            params![run, app, session],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_agent(&self, agent: i64, reply: &Reply) -> Result<()> {
        self.write(
            "UPDATE agents SET model = ?2, conversation = ?3, input_tokens = ?4, cached_tokens = ?5,
               output_tokens = ?6, limit_resets_at = ?7 WHERE id = ?1",
            params![
                agent,
                reply.model,
                reply.conversation,
                reply.tokens.input,
                reply.tokens.cached,
                reply.tokens.output,
                reply.limit_resets
            ],
        )
    }

    pub fn conversation(&self, run: i64, app: &str, session: &str) -> Result<Option<String>> {
        self.first(
            "SELECT conversation FROM agents
             WHERE run_id = ?1 AND app = ?2 AND session = ?3 AND conversation IS NOT NULL
             ORDER BY id DESC LIMIT 1",
            params![run, app, session],
            |row| row.get(0),
        )
    }

    pub fn tokens_by_model(&self, run: i64) -> Result<Vec<(String, Tokens)>> {
        self.rows(
            "SELECT coalesce(model, app), sum(input_tokens), sum(cached_tokens), sum(output_tokens) FROM agents
             WHERE run_id = ?1 GROUP BY app, model ORDER BY min(id)",
            [run],
            |row| Ok((row.get(0)?, tokens(row, 1)?)),
        )
    }

    pub fn usage(&self, since: Timestamp) -> Result<Vec<Usage>> {
        self.rows(
            "SELECT job, coalesce(model, app), count(DISTINCT runs.id),
               sum(input_tokens), sum(cached_tokens), sum(output_tokens)
             FROM agents JOIN runs ON runs.id = agents.run_id
             WHERE started_at >= ?1
             GROUP BY 1, 2 ORDER BY sum(input_tokens + output_tokens) DESC, 1, 2",
            [since],
            |row| {
                Ok(Usage {
                    job: row.get(0)?,
                    model: row.get(1)?,
                    runs: row.get(2)?,
                    tokens: tokens(row, 3)?,
                })
            },
        )
    }
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

fn tokens(row: &Row, first: usize) -> rusqlite::Result<Tokens> {
    Ok(Tokens {
        input: row.get(first)?,
        cached: row.get(first + 1)?,
        output: row.get(first + 2)?,
    })
}

fn read_run(row: &Row) -> rusqlite::Result<Run> {
    let started = |at| -> rusqlite::Result<Started> {
        Ok(Started {
            at,
            folder: row.get::<_, String>(5)?.into(),
            log: row.get::<_, String>(6)?.into(),
        })
    };
    let state = match (row.get(3)?, row.get(4)?) {
        (None, _) => State::Waiting,
        (Some(at), None) => State::Started(started(at)?),
        (Some(at), Some(finished_at)) => State::Finished(
            started(at)?,
            Finished {
                at: finished_at,
                outcome: match row.get_ref(7)?.as_str()? {
                    "ok" => Outcome::Ok,
                    _ => Outcome::Failed,
                },
                summary: row.get(8)?,
            },
        ),
    };
    Ok(Run {
        id: row.get(0)?,
        job: row.get(1)?,
        due: row.get(2)?,
        state,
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
            assert!(
                matches!(run.state, State::Finished(_, finished) if finished.summary == "Fine")
            );
            assert_eq!(store.first_limit_reset(run.id).unwrap(), None);
        }
    }

    #[test]
    fn finds_the_first_limit_reset_it_can_read() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let run = store.record_by_hand("brief").unwrap();
        for (reset, first) in [
            ("", None),
            ("2026-01-05T03:00:00Z", Some("2026-01-05T03:00:00Z")),
            ("2026-01-05T02:00:00Z", Some("2026-01-05T02:00:00Z")),
            ("soon", Some("2026-01-05T02:00:00Z")),
        ] {
            store
                .write(
                    "INSERT INTO agents (run_id, app, limit_resets_at) VALUES (?1, 'claude', ?2)",
                    params![run, reset],
                )
                .unwrap();
            let first = first.map(|at| at.parse().unwrap());
            assert_eq!(store.first_limit_reset(run).unwrap(), first, "{reset}");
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
