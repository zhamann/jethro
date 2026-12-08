use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::command::{Command, Field, Input, Kind};
use crate::config::{App, Config};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::job::{Evidence, Job, Kind as JobKind};
use crate::runner;
use crate::runs::{self, Run, Status};
use crate::{locks, process, state, time};

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "run",
            "Start a job now, in the background. A job that's off rehearses: its change commands refuse and nothing is delivered.",
            run,
        )
        .keywords(&["start", "now", "trigger", "manual", "again", "rerun", "execute"])
        .field(Field::positional("id", Kind::Text, "The job's id."))
        .field(Field::flag("wait", Kind::Switch, "Run in the foreground and print the result when it ends."))
        .field(Field::flag("queued", Kind::Integer, "Start this queued run. The tick passes it; people don't need it.")),
        Command::run(
            "tick",
            "Start every live job that's due, within each app's at_once limit. The operating system runs this every five minutes.",
            tick,
        )
        .keywords(&["due", "scheduler", "cron", "schedule"]),
        Command::run(
            "show",
            "How a job's latest run went: its result, outputs, usage and the end of its log.",
            show,
        )
        .keywords(&["latest", "last", "log", "why", "failed", "result", "history"])
        .field(Field::positional("id", Kind::Text, "The job's id."))
        .field(Field::flag("prompt", Kind::Switch, "Include the full message the agent was given.")),
        Command::run(
            "record",
            "Record the result of a job's run, from a script or a command outside the sandbox. Agents use the record tool instead.",
            record,
        )
        .keywords(&["result", "finish", "done", "outcome", "report", "status"])
        .field(Field::positional("id", Kind::Text, "The job's id."))
        .field(Field::positional(
            "status",
            Kind::Choice(&Status::NAMES),
            "ok, no_change, waiting, needs_you or failed.",
        ))
        .field(Field::positional("summary", Kind::Text, "One line of at most 500 characters."))
        .field(Field::flag("output", Kind::Repeated, "A file or URL the run produced. Repeat for each."))
        .field(Field::flag(
            "run",
            Kind::Text,
            "The run's folder. Defaults to JETHRO_RUN, then the job's latest unrecorded run.",
        )),
        Command::run(
            "start",
            "Note that an external job has started, and make its run folder. It records its result with `jethro record`.",
            start,
        )
        .keywords(&["external", "begin", "folder"])
        .field(Field::positional("id", Kind::Text, "The external job's id.")),
    ]
}

fn run(context: &Context, input: &Input) -> Result<Value> {
    if let Some(queued) = input.integer("queued") {
        return runner::execute(context, queued);
    }
    let conn = context.open()?;
    let config = context.config()?;
    let (_, job) = state::find(context, &conn, input.required("id"))?;
    if job.kind == JobKind::External {
        return Err(Error::failed(format!(
            "{} is external: whatever starts it runs it.",
            job.id
        )));
    }
    if runner::running_now(context, &conn, &job.id)? {
        return Err(Error::failed(format!("{} is already running.", job.id)));
    }
    let id = runner::queue(context, &conn, &config, &job, None)?
        .ok_or_else(|| Error::failed("Couldn't queue the run."))?;
    if input.switch("wait") {
        return runner::execute(context, id);
    }
    let run = runs::get(&conn, id)?;
    runner::spawn(context, &config, &run)?;
    Ok(
        json!({ "run": id, "job": job.id, "started": true, "live": run.live, "folder": run.folder.display().to_string() }),
    )
}

fn tick(context: &Context, _: &Input) -> Result<Value> {
    let Some(_held) = locks::try_hold(&context.locks().join("tick.lock"))? else {
        return Ok(json!({ "skipped": "another tick is running" }));
    };
    let conn = context.open()?;
    let config = context.config()?;
    beat(&conn, "tick", context.now)?;
    let stopped = sweep(context, &conn)?;
    let found = state::everything(&config, &conn)?;
    let jobs: Vec<&Job> = found.iter().flat_map(|found| &found.jobs).collect();
    for job in jobs.iter().filter(|job| job.kind != JobKind::External) {
        let since = state::note_schedule(&conn, job, context.now)?;
        let switch = state::switch(&conn, &job.id)?;
        let (true, Some(live_since)) = (switch.live, switch.live_since) else {
            continue;
        };
        let Some(slot) = job.schedule.last_due(context.now) else {
            continue;
        };
        if slot >= since.max(live_since) && context.now <= slot + job.late_after {
            runner::queue(context, &conn, &config, job, Some(slot))?;
        }
    }
    let mut started = Vec::new();
    let mut missed = Vec::new();
    let mut starting_apps: Vec<String> = Vec::new();
    let mut starting_jobs: Vec<String> = Vec::new();
    for run in runs::select(
        &conn,
        "state = 'queued' ORDER BY coalesce(slot, queued_at), id",
        [],
    )? {
        let Some(job) = jobs.iter().find(|job| job.id == run.job) else {
            close(&conn, &run, context.now, "its AUTOMATION.md is gone")?;
            continue;
        };
        if let Some(slot) = run.slot
            && context.now > slot + job.late_after
        {
            close(
                &conn,
                &run,
                context.now,
                &format!(
                    "waited for {} past its late_after and never started",
                    run.app
                ),
            )?;
            missed.push(run.job.clone());
            continue;
        }
        if runner::running_now(context, &conn, &run.job)? || starting_jobs.contains(&run.job) {
            continue;
        }
        if let Some(app) = App::parse(&run.app)
            && busy(context, &conn, &run.app, &starting_apps)? >= config.app(app).at_once as usize
        {
            continue;
        }
        runner::spawn(context, &config, &run)?;
        starting_apps.push(run.app.clone());
        starting_jobs.push(run.job.clone());
        started.push(run.job.clone());
    }
    let removed = tidy(context, &config)?;
    Ok(json!({ "started": started, "missed": missed, "stopped": stopped, "removed": removed }))
}

fn busy(context: &Context, conn: &Connection, app: &str, starting: &[String]) -> Result<usize> {
    let running = runs::select(conn, "state = 'running' AND app = ?1", [app])?
        .iter()
        .filter(|run| runner::is_alive(context, run))
        .count();
    Ok(running + starting.iter().filter(|name| *name == app).count())
}

fn sweep(context: &Context, conn: &Connection) -> Result<Vec<String>> {
    let mut stopped = Vec::new();
    for run in runs::select(conn, "state = 'running' AND app <> 'external'", [])? {
        if !runner::is_alive(context, &run) {
            close(
                conn,
                &run,
                context.now,
                "stopped before it finished: Jethro or the computer stopped mid-run",
            )?;
            stopped.push(run.job);
        }
    }
    Ok(stopped)
}

fn close(conn: &Connection, run: &Run, now: DateTime<Utc>, why: &str) -> Result<()> {
    runs::finish(conn, run.id, None, None, now)?;
    runs::record_if_silent(conn, run.id, Status::Failed, why, now)
}

pub fn beat(conn: &Connection, name: &str, now: DateTime<Utc>) -> Result<()> {
    conn.execute(
        "INSERT INTO beats (name, at) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET at = excluded.at",
        params![name, time::stamp(now)],
    )?;
    Ok(())
}

fn tidy(context: &Context, config: &Config) -> Result<usize> {
    let cutoff = context.now - config.keep_runs;
    let mut removed = 0;
    for root in [context.runs(), context.logs()] {
        let Ok(jobs) = std::fs::read_dir(&root) else {
            continue;
        };
        for job in jobs.flatten() {
            let Ok(entries) = std::fs::read_dir(job.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                if older(&entry.path(), cutoff) {
                    let path = entry.path();
                    let gone = if path.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                    removed += usize::from(gone.is_ok());
                }
            }
        }
    }
    Ok(removed)
}

fn older(path: &Path, cutoff: DateTime<Utc>) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(|modified| DateTime::<Utc>::from(modified) < cutoff)
        .unwrap_or(false)
}

fn show(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let (_, job) = state::find(context, &conn, input.required("id"))?;
    let Some(run) = runs::latest(&conn, &job.id)? else {
        return Ok(json!({ "job": job.id, "runs": 0 }));
    };
    let mut value = run.view(config.timezone);
    value["running"] = json!(runner::is_alive(context, &run));
    value["log_tail"] = json!(
        run.log
            .as_deref()
            .map(|log| process::tail(log, 4_000))
            .unwrap_or_default()
    );
    if input.switch("prompt") {
        value["prompt"] = json!(runs::prompt(&conn, run.id)?);
    }
    Ok(value)
}

fn record(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let (_, job) = state::find(context, &conn, input.required("id"))?;
    let status = Status::parse(input.required("status")).ok_or_else(|| {
        Error::usage("The status is ok, no_change, waiting, needs_you or failed.")
    })?;
    let run = target(context, &conn, &config, &job, input.text("run"))?;
    if run.job != job.id {
        return Err(Error::usage(format!(
            "That run belongs to {}, not {}.",
            run.job, job.id
        )));
    }
    let outputs = evidence(&job, &run, status, &input.list("output"), "--output")?;
    runs::record(
        &conn,
        run.id,
        status,
        input.required("summary"),
        &outputs,
        context.now,
    )?;
    if run.app == "external" {
        runs::finish(&conn, run.id, None, None, context.now)?;
    }
    Ok(runs::get(&conn, run.id)?.view(config.timezone))
}

/// Resolves a result's outputs against the run folder and checks they're the job's evidence.
/// `named` is how the caller passes outputs, for the error sentence.
pub fn evidence(
    job: &Job,
    run: &Run,
    status: Status,
    outputs: &[String],
    named: &str,
) -> Result<Vec<String>> {
    let outputs: Vec<String> = outputs
        .iter()
        .map(|output| resolve_output(&run.folder, output))
        .collect();
    if status != Status::Ok {
        return Ok(outputs);
    }
    match job.evidence {
        Evidence::File => {
            if outputs.is_empty() {
                return Err(Error::usage(format!(
                    "This job's evidence is a file: give it with {named}."
                )));
            }
            if let Some(missing) = outputs.iter().find(|output| {
                !output.contains("://")
                    && std::fs::metadata(output).map_or(true, |meta| meta.len() == 0)
            }) {
                return Err(Error::failed(format!(
                    "{missing} doesn't exist or is empty."
                )));
            }
        }
        Evidence::Url => {
            if !outputs.iter().any(|output| output.starts_with("https://")) {
                return Err(Error::usage(format!(
                    "This job's evidence is a URL: give the published page with {named}."
                )));
            }
        }
        Evidence::Nothing => {}
    }
    Ok(outputs)
}

fn resolve_output(folder: &Path, output: &str) -> String {
    if output.contains("://") || Path::new(output).is_absolute() {
        output.to_string()
    } else {
        folder.join(output).display().to_string()
    }
}

fn target(
    context: &Context,
    conn: &Connection,
    config: &Config,
    job: &Job,
    given: Option<&str>,
) -> Result<Run> {
    let from_env = context.environment.get("JETHRO_RUN").filter(|_| {
        context.environment.get("JETHRO_JOB").map(String::as_str) == Some(job.id.as_str())
    });
    if let Some(folder) = given.map(PathBuf::from).or(from_env.map(PathBuf::from)) {
        return runs::by_folder(conn, &folder);
    }
    if let Some(run) = runs::select(
        conn,
        "job = ?1 AND status IS NULL ORDER BY id DESC LIMIT 1",
        [&job.id],
    )?
    .pop()
    {
        return Ok(run);
    }
    let id = runner::queue(context, conn, config, job, None)?
        .ok_or_else(|| Error::failed("Couldn't make a run to record."))?;
    runs::finish(conn, id, None, None, context.now)?;
    runs::get(conn, id)
}

fn start(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let (_, job) = state::find(context, &conn, input.required("id"))?;
    if job.kind != JobKind::External {
        return Err(Error::usage(format!(
            "{} isn't external; start it with `jethro run {}`.",
            job.id, job.id
        )));
    }
    let id = runner::queue(context, &conn, &config, &job, None)?
        .ok_or_else(|| Error::failed("Couldn't make the run."))?;
    let run = runs::get(&conn, id)?;
    std::fs::create_dir_all(&run.folder)?;
    let log = context.logs().join(&job.id).join(format!("{id}.log"));
    runs::start(&conn, id, &log, context.now)?;
    Ok(json!({ "run": id, "job": job.id, "folder": run.folder.display().to_string() }))
}
