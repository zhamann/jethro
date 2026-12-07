use serde_json::{Value, json};

use crate::config::Config;
use crate::context::Context;
use crate::env::{self, JobEnv};
use crate::error::{Error, Result};
use crate::folder::{Effect, Folder, Tool};
use crate::job::Job;
use crate::process::{self, Output, Spec};
use crate::runner::std_duration;
use crate::runs::Run;
use crate::secrets;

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
    let mut env = env::for_job(
        context,
        config,
        &JobEnv {
            folder: &call.folder.path,
            job: &call.job.id,
            run: &call.run.folder,
            live: call.live,
        },
    );
    for (variable, name) in &call.tool.secrets {
        env.insert(variable.clone(), secrets::read(context, name)?);
    }
    let done = process::run(
        &Spec {
            program: call.tool.run.clone(),
            args: call.args.to_vec(),
            cwd: call.folder.path.clone(),
            env,
            stdin: None,
        },
        Output::Capture,
        std_duration(config.command_limit),
    )?;
    Ok(json!({
        "command": call.tool.name,
        "exit_code": done.code,
        "timed_out": done.timed_out,
        "stdout": done.stdout,
        "stderr": done.stderr,
    }))
}

pub fn listing(tools: &[&Tool]) -> String {
    tools
        .iter()
        .map(|tool| format!("- {}: {}", tool.name, tool.summary))
        .collect::<Vec<_>>()
        .join("\n")
}
