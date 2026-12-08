use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::activity;
use crate::error::{Error, Result};

const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001-schema.sql")];

pub fn create(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        crate::files::private_dir(parent)?;
    }
    let mut conn = Connection::open(path)?;
    configure(&conn)?;
    migrate(&mut conn)?;
    Ok(conn)
}

pub fn open(path: &Path) -> Result<Connection> {
    if !path.is_file() {
        return Err(Error::failed(format!(
            "No Jethro database at {}. Run `jethro init PATH` to make a jobs folder, or `jethro add PATH` to register one.",
            path.display()
        )));
    }
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure(&conn)?;
    migrate(&mut conn)?;
    Ok(conn)
}

#[cfg(test)]
pub fn open_in_memory() -> Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    configure(&conn)?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(30))?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
    Ok(())
}

pub fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let version = usize::try_from(version).unwrap_or(usize::MAX);
    if version > MIGRATIONS.len() {
        return Err(Error::failed(
            "This database was written by a newer jethro; update jethro to use it.",
        ));
    }
    if version == MIGRATIONS.len() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(version) {
        tx.execute_batch(migration)?;
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
    }
    activity::install_triggers(&tx)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_once_to_the_latest_version() {
        let mut conn = open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
    }

    #[test]
    fn only_create_makes_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("jethro.db");
        assert!(
            open(&path)
                .unwrap_err()
                .message()
                .starts_with("No Jethro database")
        );
        assert!(!path.parent().unwrap().exists());
        create(&path).unwrap();
        assert!(open(&path).is_ok());
    }

    #[test]
    fn refuses_a_newer_database() {
        let mut conn = open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 1)
            .unwrap();
        assert!(migrate(&mut conn).is_err());
    }

    #[test]
    fn every_table_is_strict() {
        let conn = open_in_memory().unwrap();
        let loose: i64 = conn
            .query_row(
                "SELECT count(*) FROM pragma_table_list WHERE schema = 'main' AND type = 'table' AND name NOT LIKE 'sqlite_%' AND strict = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(loose, 0);
    }

    #[test]
    fn enforces_its_rules() {
        let conn = open_in_memory().unwrap();
        let insert = |status: &str, summary: &str| {
            conn.execute(
                "INSERT INTO runs (job, state, app, live, folder, job_sha256, queued_at, status, summary)
                 VALUES ('a', 'finished', 'claude', 0, '/r', 'x', 't', nullif(?1, ''), nullif(?2, ''))",
                (status, summary),
            )
        };
        assert!(insert("ok", "Done").is_ok());
        assert!(insert("great", "Done").is_err());
        assert!(insert("ok", "").is_err());
        assert!(insert("ok", "two\nlines").is_err());
        assert!(insert("", "").is_ok());
        let error = conn
            .execute(
                "INSERT INTO folders (path, added_at) VALUES ('relative', 't')",
                [],
            )
            .unwrap_err();
        assert_eq!(
            crate::constraint::sentence(&error),
            "A jobs folder is an absolute path."
        );
    }
}
