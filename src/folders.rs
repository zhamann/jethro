use std::path::{Path, PathBuf};

use rusqlite::params;
use serde_json::{Value, json};

use crate::command::{Command, Field, Input, Kind};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::{config, files, folder, job, state, time};

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "init",
            "Make a jobs folder with jethro.toml, RULES.md and an example job, and register it. Creates Jethro's data folder on first use.",
            init,
        )
        .keywords(&["create", "setup", "start", "folder", "begin"])
        .field(Field::positional("path", Kind::Text, "Where to make the jobs folder; it may already exist.")),
        Command::run(
            "add",
            "Register an existing jobs folder, so its jobs are listed and scheduled.",
            add,
        )
        .keywords(&["register", "folder", "jobs", "include"])
        .field(Field::positional("path", Kind::Text, "The jobs folder, which holds a jethro.toml.")),
        Command::run(
            "remove",
            "Unregister a jobs folder. Its files and its jobs' history stay; its jobs stop running.",
            remove,
        )
        .keywords(&["unregister", "folder", "forget"])
        .field(Field::positional("path", Kind::Text, "The registered jobs folder.")),
        Command::run("folders", "List the registered jobs folders and how many jobs each has.", list)
            .keywords(&["registered", "folders", "where"]),
    ]
}

fn init(context: &Context, input: &Input) -> Result<Value> {
    let path = absolute(context, input.required("path"));
    std::fs::create_dir_all(&path)?;
    let mut created = Vec::new();
    let example = job::TEMPLATE
        .replace("ID", "example")
        .replace("NAME", "Example");
    for (relative, contents) in [
        (folder::FILE, folder::TEMPLATE),
        ("RULES.md", folder::RULES),
        ("example/AUTOMATION.md", example.as_str()),
    ] {
        if files::write_new(&path.join(relative), contents)? {
            created.push(relative);
        }
    }
    let mut value = register(context, &path)?;
    value["created"] = json!(created);
    Ok(value)
}

fn add(context: &Context, input: &Input) -> Result<Value> {
    register(context, &absolute(context, input.required("path")))
}

fn register(context: &Context, path: &Path) -> Result<Value> {
    let path = path
        .canonicalize()
        .map_err(|_| Error::failed(format!("There's no folder at {}.", path.display())))?;
    folder::Folder::load(&path)?;
    files::write_new(&context.config_file(), config::TEMPLATE)?;
    let mut conn = context.create()?;
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO folders (path, added_at) VALUES (?1, ?2) ON CONFLICT (path) DO NOTHING",
        params![path.display().to_string(), time::stamp(context.now)],
    )?;
    let jobs = state::everything(&context.config()?, &tx)?
        .into_iter()
        .find(|found| found.folder.path == path)
        .map_or(0, |found| found.jobs.len());
    tx.commit()?;
    Ok(json!({ "folder": path.display().to_string(), "jobs": jobs }))
}

fn remove(context: &Context, input: &Input) -> Result<Value> {
    let given = absolute(context, input.required("path"));
    let path = given.canonicalize().unwrap_or(given);
    let conn = context.open()?;
    let removed = conn.execute(
        "DELETE FROM folders WHERE path = ?1",
        [path.display().to_string()],
    )?;
    if removed == 0 {
        return Err(Error::failed(format!(
            "{} isn't a registered jobs folder. `jethro folders` lists them.",
            path.display()
        )));
    }
    Ok(json!({ "removed": path.display().to_string() }))
}

fn list(context: &Context, _: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let found = state::everything(&config, &conn)?;
    Ok(Value::Array(
        found
            .iter()
            .map(|found| {
                json!({
                    "folder": found.folder.path.display().to_string(),
                    "jobs": found.jobs.len(),
                })
            })
            .collect(),
    ))
}

pub fn absolute(context: &Context, path: &str) -> PathBuf {
    let path = context.expand(path);
    if path.is_absolute() {
        path
    } else {
        context.cwd.join(path)
    }
}
