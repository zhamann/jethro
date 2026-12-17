use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::context::Context;
use crate::error::{Error, Result};
use crate::jobs::{Job, Jobs};
use crate::lock::Lock;
use crate::process::{self, Ended, Spec};
use crate::store::{Finished, Outcome, Run, Started, Store};
use crate::time;

const GRACE: Duration = Duration::from_secs(10);
const SUMMARY: usize = 500;

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Terminal,
    Log,
}

pub fn tick(context: &Context) -> Result<()> {
    let (mut store, _) = context.installed()?;
    let Some(_lock) = Lock::take(&context.lock())? else {
        return Ok(());
    };
    let (_, settings) = context.installed()?;
    if !settings.is_on {
        return Ok(());
    }
    let jobs = Jobs::load(&settings.jobs_file)?;
    for (run, started, finished) in close_unfinished(context, &store)? {
        if run.due.is_some() {
            alert(context, &jobs, &run.job, &started, &finished)?;
        }
    }
    let now = context.now();
    let mut due: Vec<(DateTime<Utc>, String)> = jobs
        .jobs
        .iter()
        .filter_map(|job| {
            let at = job.schedule.last_due(now, context.zone)?;
            (at > settings.checked_at).then(|| (at, job.name.clone()))
        })
        .collect();
    due.sort();
    for run in store.record_due(&due, now)? {
        let job = jobs.find(&run.job)?;
        let started = begin(context, &store, &run)?;
        let Some(finished) = execute(context, &jobs, job, &started, Shown::Log) else {
            break;
        };
        store.finish(run.id, &finished)?;
        if finished.outcome == Outcome::Failed {
            alert(context, &jobs, &run.job, &started, &finished)?;
        }
    }
    Ok(())
}

pub fn run(context: &Context, name: &str) -> Result<()> {
    let (store, settings) = context.installed()?;
    let jobs = Jobs::load(&settings.jobs_file)?;
    let job = jobs.find(name)?;
    let _lock = take_lock(context)?;
    let run = store.record_by_hand(name)?;
    let started = begin(context, &store, &run)?;
    let finished =
        execute(context, &jobs, job, &started, Shown::Terminal).unwrap_or_else(|| Finished {
            at: context.now(),
            outcome: Outcome::Failed,
            summary: "Stopped".to_string(),
        });
    store.finish(run.id, &finished)?;
    match finished.outcome {
        Outcome::Ok => Ok(()),
        Outcome::Failed => Err(Error::failed(format!(
            "{name} failed: {}",
            finished.summary
        ))),
    }
}

pub fn take_lock(context: &Context) -> Result<Lock> {
    Lock::take(&context.lock())?.ok_or_else(|| {
        Error::failed("A job is running. `jethro status` shows which. Try again when it finishes.")
    })
}

pub fn close_unfinished(context: &Context, store: &Store) -> Result<Vec<(Run, Started, Finished)>> {
    let mut closed = Vec::new();
    for mut run in store.unfinished()? {
        let (started, summary) = match run.started.take() {
            Some(started) => (started, "Cut off before it finished"),
            None => (begin(context, store, &run)?, "Never started"),
        };
        let finished = Finished {
            at: context.now(),
            outcome: Outcome::Failed,
            summary: summary.to_string(),
        };
        store.finish(run.id, &finished)?;
        closed.push((run, started, finished));
    }
    Ok(closed)
}

fn begin(context: &Context, store: &Store, run: &Run) -> Result<Started> {
    let runs = context.data.join("runs").join(&run.job);
    let logs = context.logs().join(&run.job);
    std::fs::create_dir_all(&runs)?;
    std::fs::create_dir_all(&logs)?;
    let mut at = context.now();
    loop {
        let name = time::folder_name(at, context.zone);
        let folder = runs.join(&name);
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                let log = logs.join(format!("{name}.log"));
                std::fs::write(&log, "")?;
                let started = Started { at, folder, log };
                store.start(run.id, &started)?;
                return Ok(started);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                at += chrono::Duration::seconds(1);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn execute(
    context: &Context,
    jobs: &Jobs,
    job: &Job,
    started: &Started,
    shown: Shown,
) -> Option<Finished> {
    let script = script(context, jobs, &job.name, &job.run, started, "", shown);
    let ended = process::run(&script);
    let last = last_line(&started.log);
    let (outcome, summary) = match ended {
        Ok(Ended::Stopped) => return None,
        Ok(Ended::Exited(0)) => (Outcome::Ok, last.unwrap_or_else(|| "Done".to_string())),
        Ok(Ended::Exited(code)) => (
            Outcome::Failed,
            last.unwrap_or_else(|| format!("Exited with code {code}")),
        ),
        Ok(Ended::Killed(signal)) => (Outcome::Failed, format!("Killed by signal {signal}")),
        Err(error) => (Outcome::Failed, error.to_string()),
    };
    Some(Finished {
        at: context.now(),
        outcome,
        summary,
    })
}

fn alert(
    context: &Context,
    jobs: &Jobs,
    job: &str,
    started: &Started,
    finished: &Finished,
) -> Result<()> {
    let Some(command) = &jobs.on_failure else {
        return Ok(());
    };
    let summary = format!("{}\n", finished.summary);
    let script = script(context, jobs, job, command, started, &summary, Shown::Log);
    match process::run(&script)? {
        Ended::Exited(0) | Ended::Stopped => Ok(()),
        Ended::Exited(_) | Ended::Killed(_) => {
            eprintln!(
                "`on_failure` failed for {job}. See {}.",
                script.log.display()
            );
            Ok(())
        }
    }
}

fn script(
    context: &Context,
    jobs: &Jobs,
    job: &str,
    command: &str,
    started: &Started,
    stdin: &str,
    shown: Shown,
) -> Spec {
    let mut env = context.small_environment();
    env.insert("JETHRO_JOB".to_string(), job.to_string());
    env.insert(
        "JETHRO_RUN".to_string(),
        started.folder.display().to_string(),
    );
    Spec {
        program: "/bin/sh".into(),
        args: vec!["-c".to_string(), command.to_string()],
        cwd: jobs.folder.clone(),
        env,
        stdin: stdin.to_string(),
        log: started.log.clone(),
        echo: shown == Shown::Terminal,
        grace: GRACE,
    }
}

fn last_line(log: &Path) -> Option<String> {
    process::tail(log, 10_000)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(SUMMARY).collect())
}
