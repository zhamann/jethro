use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::cleanup;
use crate::context::Context;
use crate::error::{Error, Result};
use crate::jobs::{Job, Jobs};
use crate::lock::Lock;
use crate::process::{self, Ended, Spec};
use crate::store::{Finished, Outcome, Run, Settings, Started, Store};
use crate::time;

const GRACE: Duration = Duration::from_secs(10);
const ALERT_LIMIT: Duration = Duration::from_secs(10 * 60);
const SUMMARY: usize = 500;
const JOBS_FILE: &str = "jobs.toml";

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Terminal,
    Log,
}

struct Script<'a> {
    folder: &'a Path,
    command: &'a str,
    job: &'a str,
    run: Option<&'a Path>,
    log: &'a Path,
    limit: Option<Duration>,
    stdin: String,
    shown: Shown,
}

impl Script<'_> {
    fn run(self, context: &Context) -> Result<Ended> {
        let mut env = context.script_environment();
        env.insert("JETHRO_JOB".to_string(), self.job.to_string());
        if let Some(run) = self.run {
            env.insert("JETHRO_RUN".to_string(), run.display().to_string());
        }
        process::run(&Spec {
            program: "/bin/sh".into(),
            args: vec!["-c".to_string(), self.command.to_string()],
            cwd: self.folder.to_path_buf(),
            env,
            stdin: self.stdin,
            log: self.log.to_path_buf(),
            echo: self.shown == Shown::Terminal,
            limit: self.limit,
            grace: GRACE,
        })
    }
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
    let jobs = match Jobs::load(&settings.jobs_file) {
        Ok(jobs) => jobs,
        Err(error) => {
            if store.jobs_file_just_broke()? {
                alert_broken(context, &settings, &error);
            }
            return Err(error);
        }
    };
    store.jobs_file_works(jobs.on_failure.as_deref())?;
    for (run, started, finished) in close_unfinished(context, &store)? {
        if run.due.is_some() {
            alert(context, &jobs, &run.job, &started, &finished);
        }
    }
    if let Some(keep) = jobs.keep {
        cleanup::delete_older_than(context, keep);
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
            alert(context, &jobs, &run.job, &started, &finished);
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
    let runs = context.runs().join(&run.job);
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
    let ended = Script {
        folder: &jobs.folder,
        command: &job.run,
        job: &job.name,
        run: Some(&started.folder),
        log: &started.log,
        limit: job.limit.and_then(|limit| limit.to_std().ok()),
        stdin: String::new(),
        shown,
    }
    .run(context);
    let last = last_line(&started.log);
    let (outcome, summary) = match ended {
        Ok(Ended::Stopped) => return None,
        Ok(Ended::Exited(0)) => (Outcome::Ok, last.unwrap_or_else(|| "Done".to_string())),
        Ok(Ended::Exited(code)) => (
            Outcome::Failed,
            last.unwrap_or_else(|| format!("Exited with code {code}")),
        ),
        Ok(Ended::Killed(signal)) => (Outcome::Failed, format!("Killed by signal {signal}")),
        Ok(Ended::OutOfTime) => (
            Outcome::Failed,
            format!(
                "Stopped at its time limit of {}",
                time::length(job.limit.unwrap_or_default())
            ),
        ),
        Err(error) => (Outcome::Failed, error.to_string()),
    };
    Some(Finished {
        at: context.now(),
        outcome,
        summary,
    })
}

fn alert(context: &Context, jobs: &Jobs, job: &str, started: &Started, finished: &Finished) {
    if let Some(command) = &jobs.on_failure {
        run_alert(
            context,
            Script {
                folder: &jobs.folder,
                command,
                job,
                run: Some(&started.folder),
                log: &started.log,
                limit: Some(ALERT_LIMIT),
                stdin: format!("{}\n", finished.summary),
                shown: Shown::Log,
            },
        );
    }
}

fn alert_broken(context: &Context, settings: &Settings, error: &Error) {
    if let Some(command) = &settings.on_failure {
        run_alert(
            context,
            Script {
                folder: settings.jobs_file.parent().unwrap_or(Path::new("/")),
                command,
                job: JOBS_FILE,
                run: None,
                log: &context.logs().join("tick.log"),
                limit: Some(ALERT_LIMIT),
                stdin: format!("No jobs will run until this is fixed. {error}\n"),
                shown: Shown::Log,
            },
        );
    }
}

fn run_alert(context: &Context, script: Script) {
    let (job, log) = (script.job, script.log);
    match script.run(context) {
        Ok(Ended::Exited(0) | Ended::Stopped) => {}
        Ok(Ended::Exited(_) | Ended::Killed(_) | Ended::OutOfTime) => {
            eprintln!("`on_failure` failed for {job}. See {}.", log.display());
        }
        Err(error) => eprintln!("`on_failure` failed for {job}: {error}"),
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
