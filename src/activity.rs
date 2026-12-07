use rusqlite::Connection;

const UNLOGGED: [&str; 3] = ["activity", "prompts", "beats"];
const ACTIONS: [(&str, &str, &str, &str); 3] = [
    ("insert", "INSERT", "NULL", "NEW"),
    ("update", "UPDATE", "OLD", "NEW"),
    ("delete", "DELETE", "OLD", "NULL"),
];

pub fn install_triggers(conn: &Connection) -> rusqlite::Result<()> {
    for name in names(
        conn,
        "SELECT name FROM sqlite_schema WHERE type = 'trigger' AND name LIKE 'activity\\_%' ESCAPE '\\'",
    )? {
        conn.execute_batch(&format!("DROP TRIGGER \"{name}\";"))?;
    }
    for table in names(
        conn,
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
    )? {
        if UNLOGGED.contains(&table.as_str()) {
            continue;
        }
        let columns = names(
            conn,
            &format!("SELECT name FROM pragma_table_info('{table}')"),
        )?;
        for (action, event, before, after) in ACTIONS {
            let row = if before == "OLD" { "OLD" } else { "NEW" };
            conn.execute_batch(&format!(
                "CREATE TRIGGER \"activity_{table}_{action}\" AFTER {event} ON \"{table}\" BEGIN
                   INSERT INTO activity (at, table_name, row_id, action, before, after)
                   VALUES (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), '{table}', {row}.id, '{action}', {}, {});
                 END;",
                snapshot(before, &columns),
                snapshot(after, &columns),
            ))?;
        }
    }
    Ok(())
}

fn snapshot(row: &str, columns: &[String]) -> String {
    if row == "NULL" {
        return "NULL".to_string();
    }
    let pairs: Vec<String> = columns
        .iter()
        .map(|column| format!("'{column}', {row}.\"{column}\""))
        .collect();
    format!("json_object({})", pairs.join(", "))
}

fn names(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = conn.prepare(sql)?;
    let rows = statement.query_map([], |row| row.get(0))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use crate::db;

    #[test]
    fn logs_every_change_with_its_rows() {
        let conn = db::open_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO jobs (job) VALUES ('brief');
             UPDATE jobs SET live = 1, live_since = 't' WHERE job = 'brief';
             DELETE FROM jobs;",
        )
        .unwrap();
        let rows: Vec<(String, Option<String>)> = conn
            .prepare("SELECT action, after FROM activity WHERE table_name = 'jobs' ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].0, "insert");
        assert!(rows[1].1.as_deref().unwrap().contains("\"live\":1"));
        assert_eq!(rows[2], ("delete".to_string(), None));
    }

    #[test]
    fn leaves_heartbeats_and_prompts_out() {
        let conn = db::open_in_memory().unwrap();
        conn.execute("INSERT INTO beats (name, at) VALUES ('tick', 't')", [])
            .unwrap();
        let logged: i64 = conn
            .query_row("SELECT count(*) FROM activity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(logged, 0);
    }
}
