use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::command::{Command, Field, Input, Kind};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::folder::{Effect, Folder};
use crate::job::{Job, hex};
use crate::runs::{self, Run};
use crate::{state, time, tools};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Action {
    pub command: String,
    pub args: Vec<String>,
    pub files: BTreeMap<String, String>,
}

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "ask",
            "Add something for a person to decide, from a script or command. Agents use the ask tool instead.",
            ask,
        )
        .keywords(&["decide", "question", "escalate", "flag", "needs"])
        .field(Field::positional("id", Kind::Text, "The job it's about."))
        .field(Field::positional("title", Kind::Text, "What needs deciding, in one line."))
        .field(Field::flag("detail", Kind::Text, "What the person needs to decide well.")),
        Command::run(
            "asks",
            "Everything waiting for a person, with any action that approving it would run.",
            list,
        )
        .keywords(&["waiting", "decide", "pending", "inbox", "open", "me", "need"]),
        Command::run(
            "approve",
            "Approve an ask and run its action exactly as proposed. Refuses if a file it names changed, unless --accept-changes.",
            approve,
        )
        .keywords(&["yes", "allow", "send", "action", "confirm", "accept"])
        .field(Field::positional("number", Kind::Integer, "The ask's number."))
        .field(Field::flag(
            "accept-changes",
            Kind::Switch,
            "Run it even though a file it names changed since the ask, because you changed it.",
        )),
        Command::run("deny", "Close an ask with an action without running anything.", deny)
            .keywords(&["no", "reject", "decline", "skip", "action"])
            .field(Field::positional("number", Kind::Integer, "The ask's number.")),
        Command::run("close", "Close an ask that has no action, once it's dealt with.", close)
            .keywords(&["done", "resolve", "dismiss", "handled"])
            .field(Field::positional("number", Kind::Integer, "The ask's number.")),
    ]
}

pub fn create(
    conn: &Connection,
    job: &str,
    run: Option<i64>,
    title: &str,
    detail: &str,
    action: Option<&Action>,
    now: DateTime<Utc>,
) -> Result<i64> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM asks WHERE job = ?1 AND title = ?2 AND state = 'open'",
            params![job, title],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(number) = existing {
        return Ok(number);
    }
    let action = action.map(serde_json::to_string).transpose()?;
    conn.execute(
        "INSERT INTO asks (job, run_id, title, detail, action, asked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![job, run, title, detail.trim(), action, time::stamp(now)],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn proposal(
    folder: &Folder,
    job: &Job,
    run: &Run,
    command: &str,
    args: &[String],
) -> Result<Action> {
    let tool = tools::find(folder, job, command)?;
    if tool.effect != Effect::Contact {
        return Err(Error::usage(format!(
            "{command} isn't a contact command; run it with the command tool instead of asking."
        )));
    }
    let mut files = BTreeMap::new();
    for arg in args {
        let path = if Path::new(arg).is_absolute() {
            Path::new(arg).to_path_buf()
        } else {
            run.folder.join(arg)
        };
        if path.starts_with(&run.folder) && path.is_file() {
            files.insert(path.display().to_string(), digest(&path)?);
        }
    }
    Ok(Action {
        command: command.to_string(),
        args: args.to_vec(),
        files,
    })
}

fn digest(path: &Path) -> Result<String> {
    Ok(hex(&Sha256::digest(std::fs::read(path)?)))
}

struct Ask {
    number: i64,
    job: String,
    run: Option<i64>,
    title: String,
    detail: String,
    action: Option<Action>,
    state: String,
    asked_at: String,
}

fn load(conn: &Connection, condition: &str, values: impl rusqlite::Params) -> Result<Vec<Ask>> {
    let mut statement = conn.prepare(&format!(
        "SELECT id, job, run_id, title, detail, action, state, asked_at FROM asks WHERE {condition}"
    ))?;
    let rows = statement.query_map(values, |row| {
        Ok(Ask {
            number: row.get(0)?,
            job: row.get(1)?,
            run: row.get(2)?,
            title: row.get(3)?,
            detail: row.get(4)?,
            action: row
                .get::<_, Option<String>>(5)?
                .and_then(|text| serde_json::from_str(&text).ok()),
            state: row.get(6)?,
            asked_at: row.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn view(ask: &Ask) -> Value {
    json!({
        "number": ask.number,
        "job": ask.job,
        "title": ask.title,
        "detail": ask.detail,
        "action": ask.action.as_ref().map(|action| json!({ "command": action.command, "args": action.args })),
        "asked": ask.asked_at,
    })
}

pub fn open(conn: &Connection) -> Result<Vec<Value>> {
    Ok(load(conn, "state = 'open' ORDER BY id", [])?
        .iter()
        .map(view)
        .collect())
}

fn one(conn: &Connection, number: i64) -> Result<Ask> {
    let ask = load(conn, "id = ?1", [number])?
        .pop()
        .ok_or_else(|| Error::failed(format!("There's no ask {number}.")))?;
    if ask.state != "open" {
        return Err(Error::failed(format!(
            "Ask {number} is already {}.",
            ask.state
        )));
    }
    Ok(ask)
}

fn settle(
    conn: &Connection,
    number: i64,
    state: &str,
    outcome: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    conn.execute(
        "UPDATE asks SET state = ?2, outcome = ?3, settled_at = ?4 WHERE id = ?1",
        params![number, state, outcome, time::stamp(now)],
    )?;
    Ok(())
}

fn ask(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let (_, job) = state::find(context, &conn, input.required("id"))?;
    let number = create(
        &conn,
        &job.id,
        None,
        input.required("title"),
        input.text("detail").unwrap_or_default(),
        None,
        context.now,
    )?;
    Ok(json!({ "number": number }))
}

fn list(context: &Context, _: &Input) -> Result<Value> {
    Ok(Value::Array(open(&context.open()?)?))
}

fn approve(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let number = input.integer("number").unwrap_or_default();
    let ask = one(&conn, number)?;
    let action = ask.action.as_ref().ok_or_else(|| {
        Error::usage(format!(
            "Ask {number} has no action to run; close it with `jethro close {number}` once it's dealt with."
        ))
    })?;
    let changed: Vec<&String> = action
        .files
        .iter()
        .filter(|(path, sha)| digest(Path::new(path)).ok().as_ref() != Some(*sha))
        .map(|(path, _)| path)
        .collect();
    if !changed.is_empty() && !input.switch("accept-changes") {
        return Err(Error::failed(format!(
            "{} changed since the ask was made. If that change is yours, approve with --accept-changes.",
            changed
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let (folder, job) = state::find(context, &conn, &ask.job)?;
    let tool = tools::find(&folder, &job, &action.command)?;
    if tool.effect != Effect::Contact {
        return Err(Error::failed(format!(
            "{} is no longer a contact command, so this ask can't run it.",
            action.command
        )));
    }
    let run = match ask.run {
        Some(id) => runs::get(&conn, id)?,
        None => return Err(Error::failed("This ask has no run to act from.")),
    };
    let config = context.config()?;
    let result = tools::invoke(
        context,
        &config,
        &tools::Call {
            folder: &folder,
            job: &job,
            tool,
            args: &action.args,
            run: &run,
            live: true,
        },
    )?;
    let succeeded = result["exit_code"] == json!(0) && result["timed_out"] == json!(false);
    let outcome: String = result["stdout"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(2000)
        .collect();
    settle(
        &conn,
        number,
        if succeeded { "approved" } else { "failed" },
        &outcome,
        context.now,
    )?;
    Ok(json!({ "number": number, "ran": action.command, "succeeded": succeeded, "result": result }))
}

fn deny(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let number = input.integer("number").unwrap_or_default();
    let ask = one(&conn, number)?;
    if ask.action.is_none() {
        return Err(Error::usage(format!(
            "Ask {number} has no action; close it with `jethro close {number}`."
        )));
    }
    settle(&conn, number, "denied", "", context.now)?;
    Ok(json!({ "number": number, "denied": true }))
}

fn close(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let number = input.integer("number").unwrap_or_default();
    let ask = one(&conn, number)?;
    if ask.action.is_some() {
        return Err(Error::usage(format!(
            "Ask {number} has an action: approve it with `jethro approve {number}` or drop it with `jethro deny {number}`."
        )));
    }
    settle(&conn, number, "closed", "", context.now)?;
    Ok(json!({ "number": number, "closed": true, "title": ask.title, "detail": ask.detail }))
}
