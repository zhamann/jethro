use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::command::{Command, Field, Input, Kind};
use crate::config::Config;
use crate::context::Context;
use crate::env::{self, JobEnv};
use crate::error::{Error, Result};
use crate::folder::{Effect, Folder, Tool};
use crate::job::Job;
use crate::process::{self, Output, Spec};
use crate::runner::std_duration;
use crate::runs::Run;
use crate::{folders, secrets, state};

pub struct Call<'a> {
    pub folder: &'a Folder,
    pub job: &'a Job,
    pub tool: &'a Tool,
    pub args: &'a [String],
    pub run: &'a Run,
    pub live: bool,
}

pub fn find<'a>(folder: &'a Folder, job: &Job, name: &str) -> Result<&'a Tool> {
    if !job.commands.iter().any(|declared| declared == name) {
        return Err(Error::failed(format!(
            "{} can't use the command {name}; its header's `commands` doesn't name it.",
            job.id
        )));
    }
    folder
        .commands
        .get(name)
        .ok_or_else(|| Error::failed(format!("There's no command {name} in jethro.toml.")))
}

pub fn invoke(context: &Context, config: &Config, call: &Call) -> Result<Value> {
    if call.tool.effect == Effect::Change && !call.live {
        return Err(Error::failed(format!(
            "{} changes things, and {} isn't live, so this run is a rehearsal. Note what you would have done and finish.",
            call.tool.name, call.job.id
        )));
    }
    let env = env::for_job(
        context,
        config,
        &JobEnv {
            folder: &call.folder.path,
            job: &call.job.id,
            run: &call.run.folder,
            live: call.live,
        },
    );
    execute(
        context,
        config,
        call.tool,
        call.args,
        &call.folder.path,
        env,
    )
}

pub fn command() -> Command {
    Command::run(
        "call",
        "Run a declared read or change command yourself, with its secrets, from a terminal or a chat. A contact command runs only from an approved ask, and an agent uses its command tool instead.",
        call,
    )
    .keywords(&["command", "secrets", "person", "chat", "invoke", "execute", "manual", "by hand"])
    .field(Field::flag(
        "folder",
        Kind::Text,
        "The jobs folder whose jethro.toml declares it, when more than one does. Give it before NAME.",
    ))
    .field(Field::positional("name", Kind::Text, "The command's name in jethro.toml."))
    .field(Field {
        required: false,
        ..Field::positional("args", Kind::Rest, "The arguments to pass it, exactly as given.")
    })
}

fn call(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let name = input.required("name");
    let folder = declaring(context, &conn, name, input.text("folder"))?;
    let tool = &folder.commands[name];
    if tool.effect == Effect::Contact {
        return Err(Error::failed(format!(
            "{name} contacts someone, so it runs only from an ask a person approves: see `jethro asks`."
        )));
    }
    let mut env = env::base(context, &config);
    env.insert(
        "JETHRO_FOLDER".to_string(),
        folder.path.display().to_string(),
    );
    execute(
        context,
        &config,
        tool,
        &input.list("args"),
        &folder.path,
        env,
    )
}

fn declaring(
    context: &Context,
    conn: &Connection,
    name: &str,
    chosen: Option<&str>,
) -> Result<Folder> {
    let registered = state::folders(conn)?;
    let searched = match chosen {
        Some(given) => {
            let path = folders::absolute(context, given)
                .canonicalize()
                .ok()
                .filter(|path| registered.contains(path))
                .ok_or_else(|| {
                    Error::failed(format!(
                        "{given} isn't a registered jobs folder; `jethro folders` lists them."
                    ))
                })?;
            vec![path]
        }
        None => registered,
    };
    let mut found = Vec::new();
    for path in searched {
        let folder = Folder::load(&path)?;
        if folder.commands.contains_key(name) {
            found.push(folder);
        }
    }
    match found.len() {
        0 => Err(Error::failed(format!(
            "No registered jobs folder declares a command {name} in its jethro.toml."
        ))),
        1 => Ok(found.remove(0)),
        _ => Err(Error::usage(format!(
            "{name} is declared in {}; choose one with --folder.",
            found
                .iter()
                .map(|folder| folder.path.display().to_string())
                .collect::<Vec<_>>()
                .join(" and ")
        ))),
    }
}

fn execute(
    context: &Context,
    config: &Config,
    tool: &Tool,
    args: &[String],
    cwd: &Path,
    mut env: BTreeMap<String, String>,
) -> Result<Value> {
    add_secrets(context, &tool.secrets, &mut env)?;
    let done = process::run(
        &Spec {
            program: tool.run.clone(),
            args: args.to_vec(),
            cwd: cwd.to_path_buf(),
            env,
            stdin: None,
        },
        Output::Capture,
        std_duration(config.command_limit),
    )?;
    Ok(json!({
        "command": tool.name,
        "exit_code": done.code,
        "timed_out": done.timed_out,
        "stdout": done.stdout,
        "stderr": done.stderr,
    }))
}

/// Gives a process the secrets of every declared command whose `run` is the same file, so a
/// `prepare`, script, delivery or check that is a declared command gets what that command gets.
pub fn secrets_for(
    context: &Context,
    folder: &Folder,
    program: &Path,
    env: &mut BTreeMap<String, String>,
) -> Result<()> {
    for tool in folder.commands.values().filter(|tool| tool.run == program) {
        add_secrets(context, &tool.secrets, env)?;
    }
    Ok(())
}

fn add_secrets(
    context: &Context,
    wanted: &BTreeMap<String, String>,
    env: &mut BTreeMap<String, String>,
) -> Result<()> {
    for (variable, name) in wanted {
        env.insert(variable.clone(), secrets::read(context, name)?);
    }
    Ok(())
}

pub fn listing(tools: &[&Tool]) -> String {
    tools
        .iter()
        .map(|tool| format!("- {}: {}", tool.name, tool.summary))
        .collect::<Vec<_>>()
        .join("\n")
}
