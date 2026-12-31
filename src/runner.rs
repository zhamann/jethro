use std::path::Path;
use std::sync::Arc;
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};

use crate::cleanup;
use crate::context::Context;
use crate::error::{Error, Result, USAGE_LIMIT_CODE, sentence};
use crate::jobs::{Job, Jobs};
use crate::lock::Lock;
use crate::process::{self, Ended, Shown, Spec};
use crate::store::{Finished, Outcome, Settings, Started, State, Store, Time, Waiting};
use crate::time;

const GRACE: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(100);
const AFTER_RESET: SignedDuration = SignedDuration::from_mins(1);
const ALERT_LIMIT: Duration = Duration::from_secs(10 * 60);
const SUMMARY: usize = 500;
const JOBS_FILE: &str = "jobs.toml";
const CUT_OFF: &str = "Cut off before it finished";

pub fn tick(context: &Context) -> Result<()> {
    let (store, settings) = context.installed()?;
    let Some(_lock) = Lock::take(&context.lock())? else {
        return Ok(());
    };
    let every = SignedDuration::from_mins(settings.every_minutes.into());
    let mut checked_at = context.now();
    let mut jobs = check(context, &store);
    let check_is_due = |checked_at| context.now().duration_since(checked_at) >= every;
    thread::scope(|scope| {
        let mut running: Vec<ScopedJoinHandle<()>> = Vec::new();
        while !process::is_stopping() {
            if let Ok(Some(jobs)) = &jobs {
                start_due(scope, context, &store, jobs, &mut running)?;
            }
            if running.is_empty() {
                break;
            }
            let started = running.len();
            while running.len() == started && !check_is_due(checked_at) {
                thread::sleep(PAUSE);
                running.retain(|run| !run.is_finished());
            }
            if check_is_due(checked_at) {
                checked_at = context.now();
                jobs = check(context, &store);
            }
        }
        Ok(())
    })
    .and(jobs.map(|_| ()))
}

fn check(context: &Context, store: &Store) -> Result<Option<Arc<Jobs>>> {
    let Some(settings) = store.settings()?.filter(|settings| settings.is_on) else {
        return Ok(None);
    };
    for problem in store.unreadable_times()? {
        eprintln!("{problem}");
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
    for (job, started) in close_cut_off(context, store)? {
        alert_failed(context, &jobs, &job, &started, CUT_OFF);
    }
    if let Some(keep) = jobs.keep {
        cleanup::delete_older_than(context, keep, &store.folders_in_use()?);
    }
    let now = context.now();
    let mut due: Vec<(Timestamp, &str)> = Vec::new();
    for job in &jobs.jobs {
        let since = match settings.checked_at {
            Time::At(at) => at,
            Time::Unreadable(_) => store.last_known(&job.name)?.unwrap_or(now),
        };
        let at = job.schedule.last_due(now, &context.zone);
        due.extend(
            at.filter(|at| *at > since)
                .map(|at| (at, job.name.as_str())),
        );
    }
    due.sort();
    store.record_due(&due, now)?;
    Ok(Some(Arc::new(jobs)))
}

fn start_due<'scope>(
    scope: &'scope Scope<'scope, '_>,
    context: &'scope Context,
    store: &Store,
    jobs: &Arc<Jobs>,
    running: &mut Vec<ScopedJoinHandle<'scope, ()>>,
) -> Result<()> {
    let now = context.now();
    for run in store.waiting()?.into_iter().filter(|run| run.due <= now) {
        if running.len() >= jobs.at_once {
            break;
        }
        if jobs.find(&run.job).is_err() {
            store.forget(run.id)?;
            continue;
        }
        let Some(lock) = Lock::take(&context.job_lock(&run.job))? else {
            continue;
        };
        let started = begin(context, store, run.id, &run.job)?;
        let jobs = Arc::clone(jobs);
        running.push(scope.spawn(move || {
            let _lock = lock;
            carry_out(context, &jobs, &run, &started);
        }));
    }
    Ok(())
}

fn carry_out(context: &Context, jobs: &Jobs, run: &Waiting, started: &Started) {
    let result = jobs.find(&run.job).and_then(|job| {
        let mut finished = execute(context, jobs, job, started, Shown::InLog);
        let store = context.store()?;
        match finished.outcome {
            Outcome::Stopped => return Ok(()),
            Outcome::HitLimit => {
                if let Some(resets) = store.first_limit_reset(run.id)? {
                    let again = resets.max(context.now()) + AFTER_RESET;
                    store.run_again(&run.job, again)?;
                    finished.summary = format!(
                        "{} {} runs again {}.",
                        sentence(&finished.summary),
                        run.job,
                        time::spoken(again, &context.zone)
                    );
                }
            }
            Outcome::Ok | Outcome::Failed => {}
        }
        store.finish(run.id, &finished)?;
        if finished.outcome != Outcome::Ok {
            alert_failed(context, jobs, &run.job, started, &finished.summary);
        }
        Ok(())
    });
    if let Err(error) = result {
        eprintln!("Couldn't record a run of {}: {error}", run.job);
    }
}

pub fn run(context: &Context, name: &str) -> Result<()> {
    let (store, settings) = context.installed()?;
    let jobs = Jobs::load(&settings.jobs_file)?;
    let job = jobs.find(name)?;
    let _lock = Lock::take(&context.job_lock(name))?.ok_or_else(|| {
        Error::failed(format!(
            "{name} is already running. Try again when it finishes."
        ))
    })?;
    let run = store.record_by_hand(name)?;
    let started = begin(context, &store, run, name)?;
    let finished = execute(context, &jobs, job, &started, Shown::InTerminal);
    store.finish(run, &finished)?;
    if finished.outcome == Outcome::Ok {
        return Ok(());
    }
    Err(Error::failed(format!(
        "{name} failed: {}",
        finished.summary
    )))
}

pub fn close_cut_off(context: &Context, store: &Store) -> Result<Vec<(String, Started)>> {
    let mut scheduled = Vec::new();
    for run in store.unfinished()? {
        let Some(_lock) = Lock::take(&context.job_lock(&run.job))? else {
            continue;
        };
        // WARNING: the run may have finished before its lock was free, so read it again.
        match store.run(run.id)?.map(|run| run.state) {
            Some(State::Started(started)) => {
                let finished = Finished {
                    at: Time::At(context.now()),
                    outcome: Outcome::Failed,
                    summary: CUT_OFF.to_string(),
                };
                store.finish(run.id, &finished)?;
                if run.due.is_some() {
                    scheduled.push((run.job, started));
                }
            }
            Some(State::Waiting) => store.forget(run.id)?,
            Some(State::Finished(..)) | None => {}
        }
    }
    Ok(scheduled)
}

fn begin(context: &Context, store: &Store, run: i64, job: &str) -> Result<Started> {
    let runs = context.runs().join(job);
    let logs = context.logs().join(job);
    std::fs::create_dir_all(&runs)?;
    std::fs::create_dir_all(&logs)?;
    let mut at = context.now();
    loop {
        let name = time::folder_name(at, &context.zone);
        let folder = runs.join(&name);
        match std::fs::create_dir(&folder) {
            Ok(()) => {
                let log = logs.join(format!("{name}.log"));
                std::fs::write(&log, "")?;
                let started = Started {
                    at: Time::At(at),
                    folder,
                    log,
                };
                store.start(run, &started)?;
                return Ok(started);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                at += SignedDuration::from_secs(1);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn execute(context: &Context, jobs: &Jobs, job: &Job, started: &Started, shown: Shown) -> Finished {
    let ended = process::run(&Spec {
        limit: job.limit,
        shown,
        ..script(context, &jobs.folder, &job.run, &job.name, Some(started))
    });
    let (outcome, summary) = match ended {
        Ok(Ended::Exited(code)) => {
            let outcome = match code {
                0 => Outcome::Ok,
                USAGE_LIMIT_CODE => Outcome::HitLimit,
                _ => Outcome::Failed,
            };
            let summary = last_line(&started.log).unwrap_or_else(|| match code {
                0 => "Done".to_string(),
                _ => format!("Exited with code {code}"),
            });
            (outcome, summary)
        }
        Ok(Ended::Killed(signal)) => (Outcome::Failed, format!("Killed by signal {signal}")),
        Ok(Ended::Stopped) => (Outcome::Stopped, "Stopped".to_string()),
        Ok(Ended::OutOfTime(limit)) => {
            let limit = time::length(limit);
            (
                Outcome::Failed,
                format!("Stopped at its time limit of {limit}"),
            )
        }
        Err(error) => (Outcome::Failed, error.to_string()),
    };
    Finished {
        at: Time::At(context.now()),
        outcome,
        summary,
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

fn script(
    context: &Context,
    folder: &Path,
    command: &str,
    job: &str,
    run: Option<&Started>,
) -> Spec {
    let mut env = context.small_environment(&context.usual_path());
    env.insert("JETHRO_JOB".to_string(), job.to_string());
    if let Some(run) = run {
        let folder = run.folder.display().to_string();
        env.insert("JETHRO_RUN".to_string(), folder);
    }
    Spec {
        program: "/bin/sh".into(),
        args: vec!["-c".to_string(), command.to_string()],
        cwd: folder.to_path_buf(),
        env,
        stdin: String::new(),
        log: run.map_or_else(|| context.logs().join("tick.log"), |run| run.log.clone()),
        shown: Shown::InLog,
        limit: None,
        grace: GRACE,
    }
}

fn alert_failed(context: &Context, jobs: &Jobs, job: &str, started: &Started, summary: &str) {
    if let Some(command) = &jobs.on_failure {
        let script = script(context, &jobs.folder, command, job, Some(started));
        alert(job, summary, script);
    }
}

fn alert_broken(context: &Context, settings: &Settings, error: &Error) {
    if let Some(command) = &settings.on_failure {
        let folder = settings.jobs_file.parent().unwrap_or(Path::new("/"));
        let message = format!("No jobs will run until this is fixed. {error}");
        let script = script(context, folder, command, JOBS_FILE, None);
        alert(JOBS_FILE, &message, script);
    }
}

fn alert(job: &str, message: &str, script: Spec) {
    let script = Spec {
        stdin: format!("{message}\n"),
        limit: Some(ALERT_LIMIT),
        ..script
    };
    match process::run(&script) {
        Ok(Ended::Exited(0) | Ended::Stopped) => {}
        Ok(Ended::Exited(_) | Ended::Killed(_) | Ended::OutOfTime(_)) => eprintln!(
            "`on_failure` failed for {job}. See {}.",
            script.log.display()
        ),
        Err(error) => eprintln!("`on_failure` failed for {job}: {error}"),
    }
}
