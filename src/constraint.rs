use crate::error::sentence as finish;

pub fn sentence(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqliteFailure(failure, Some(message)) => {
            if matches!(
                failure.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) {
                return "The database is busy; try again in a moment.".to_string();
            }
            from_message(message)
        }
        other => finish(&other.to_string()),
    }
}

pub fn is_unique(error: &rusqlite::Error) -> bool {
    error.to_string().contains("UNIQUE constraint failed")
}

fn from_message(message: &str) -> String {
    if let Some(name) = message.strip_prefix("CHECK constraint failed: ") {
        return finish(name);
    }
    if let Some(target) = message.strip_prefix("UNIQUE constraint failed: ") {
        return finish(&format!("That {target} is already taken"));
    }
    if message == "FOREIGN KEY constraint failed" {
        return "That refers to something that doesn't exist.".to_string();
    }
    finish(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn names_the_broken_rule() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (x INTEGER CONSTRAINT \"X is positive.\" CHECK (x > 0) UNIQUE) STRICT;",
        )
        .unwrap();
        let error = conn.execute("INSERT INTO t VALUES (-1)", []).unwrap_err();
        assert_eq!(sentence(&error), "X is positive.");
        conn.execute("INSERT INTO t VALUES (1)", []).unwrap();
        let error = conn.execute("INSERT INTO t VALUES (1)", []).unwrap_err();
        assert!(is_unique(&error));
    }
}
