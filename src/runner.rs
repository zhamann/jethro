use std::path::{Path, PathBuf};

use chrono::{Duration, Utc};
use rusqlite::Connection;
use serde_json::Value;

use crate::apps::{self, Sandbox, Server, Trouble};
use crate::config::{App, Config};
use crate::context::Context;
use crate::env::{self, JobEnv};
use crate::error::{Error, Result};
use crate::folder::Folder;
use crate::job::{Evidence, Job, Kind};
use crate::process::{self, Output, Spec};
use crate::runs::{self, NewRun, Run, Status};
use crate::{locks, state, time, tools};

pub fn lock_path(context: &Context, run: i64) -> PathBuf {
    context.locks().join(format!("run-{run}.lock"))
}

pub fn is_alive(context: &Context, run: &Run) -> bool {
    run.state == "running" && (run.app == "external" || locks::is_held(&lock_path(context, run.id)))
}

pub fn working_folder(
    context: &Context,
    config: &Config,
    job: &Job,
    now: chrono::DateTime<Utc>,
) -> PathBuf {
    match &job.workdir {
        Some(name) => context.workdirs().join(name),
        None => context
            .runs()
            .join(&job.id)
            .join(time::folder_name(now, config.timezone)),
    }
}

pub fn queue(
    context: &Context,
    conn: &Connection,
    config: &Config,
    job: &Job,
    slot: Option<chrono::DateTime<Utc>>,
) -> Result<Option<i64>> {
    let live = state::switch(conn, &job.id)?.live;
    let model = job_model(config, job);
    runs::queue(
        conn,
        &NewRun {
            job: &job.id,
            slot,
            app: job.kind.name(),
            model: model.as_deref(),
            live,
            folder: &working_folder(context, config, job, context.now),
            job_sha256: &job.sha256,
            now: context.now,
        },
    )
}

fn job_model(config: &Config, job: &Job) -> Option<String> {
    match job.kind {
        Kind::Agent(app) => job.model.clone().or(config.app(app).model),
        _ => None,
    }
}

pub fn running_now(context: &Context, conn: &Connection, job: &str) -> Result<bool> {
    Ok(runs::select(conn, "job = ?1 AND state = 'running'", [job])?
        .iter()
        .any(|run| is_alive(context, run)))
}

pub fn spawn(context: &Context, config: &Config, run: &Run) -> Result<()> {
    process::spawn_detached(&Spec {
        program: context.exe.clone(),
        args: vec![
            "--data".to_string(),
            context.data.display().to_string(),
            "run".to_string(),
            run.job.clone(),
            "--queued".to_string(),
            run.id.to_string(),
            "--wait".to_string(),
        ],
        cwd: context.data.clone(),
        env: env::base(context, config),
        stdin: None,
    })
}

pub fn execute(context: &Context, id: i64) -> Result<Value> {
    let _held = locks::try_hold(&lock_path(context, id))?
        .ok_or_else(|| Error::failed(format!("Run {id} is already going.")))?;
    let conn = context.open()?;
    let config = context.config()?;
    let run = runs::get(&conn, id)?;
    if run.state != "queued" {
        return Err(Error::failed(format!("Run {id} has already started.")));
    }
    let now = || Utc::now().max(context.now);
    let log = context.logs().join(&run.job).join(format!("{id}.log"));
    crate::files::private_dir(log.parent().unwrap_or(&context.data))?;
    runs::start(&conn, id, &log, now())?;
    let found = state::find(context, &conn, &run.job);
    let outcome = match &found {
        Ok((folder, job)) => go(context, &conn, &config, &run, folder, job, &log),
        Err(error) => Err(Error::failed(error.message().to_string())),
    };
    let (code, timed_out) = match &outcome {
        Ok(ended) => (ended.code, ended.timed_out),
        Err(_) => (None, false),
    };
    let text = process::tail(&log, 20_000);
    let usage = apps::usage(&text);
    runs::finish(&conn, id, code, usage.as_ref(), now())?;
    let silent = runs::get(&conn, id)?.status.is_none();
    if silent {
        let (status, summary) = match &outcome {
            Err(error) => (Status::Failed, error.message().to_string()),
            Ok(Ended { settled: true, .. }) => (
                Status::Failed,
                "`prepare` printed nothing but recorded no result".to_string(),
            ),
            Ok(_) => match &found {
                Ok((_, job))
                    if job.kind == Kind::Script
                        && job.evidence == Evidence::Nothing
                        && code == Some(0)
                        && !timed_out =>
                {
                    (
                        Status::Ok,
                        format!(
                            "`{}` finished",
                            job.run.as_deref().unwrap_or_default().join(" ")
                        ),
                    )
                }
                _ => reason(&run, &config, code, timed_out, &text),
            },
        };
        runs::record(&conn, id, status, &summary, &[], now())?;
    }
    if let Ok((folder, job)) = &found {
        deliver(context, &conn, &config, folder, job, id)?;
    }
    Ok(runs::get(&conn, id)?.view(config.timezone))
}

struct Ended {
    code: Option<i32>,
    timed_out: bool,
    settled: bool,
}

fn go(
    context: &Context,
    conn: &Connection,
    config: &Config,
    run: &Run,
    folder: &Folder,
    job: &Job,
    log: &Path,
) -> Result<Ended> {
    std::fs::create_dir_all(&run.folder)?;
    let env = env::for_job(
        context,
        config,
        &JobEnv {
            folder: &folder.path,
            job: &job.id,
            run: &run.folder,
            live: run.live,
        },
    );
    let prepared = match &job.prepare {
        Some(words) => {
            let done = process::run(
                &spec(context, folder, words, &folder.path, env.clone(), None)?,
                Output::Capture,
                std_duration(config.prepare_limit),
            )?;
            std::fs::write(
                log,
                format!("$ {}\n{}{}", words.join(" "), done.stdout, done.stderr),
            )?;
            if done.timed_out {
                return Err(Error::failed(format!(
                    "`{}` didn't finish in {} minutes",
                    words.join(" "),
                    config.prepare_limit.num_minutes()
                )));
            }
            if !done.succeeded() {
                return Err(Error::failed(format!(
                    "`{}` failed: {}",
                    words.join(" "),
                    done.complaint()
                )));
            }
            if done.stdout.trim().is_empty() {
                return Ok(Ended {
                    code: Some(0),
                    timed_out: false,
                    settled: true,
                });
            }
            Some(done.stdout.trim().to_string())
        }
        None => None,
    };
    let limit = std_duration(config.run_limit);
    let done = match job.kind {
        Kind::Agent(app) => {
            let text = prompt(
                config,
                folder,
                job,
                &run.folder,
                &job.prepare,
                prepared.as_deref(),
            )?;
            runs::set_prompt(conn, run.id, &text)?;
            let program = app_program(config, app)?;
            let sandbox = sandbox(context, config, folder, &run.folder, &program);
            let server = Server {
                program: context.exe.clone(),
                args: vec![
                    "--data".to_string(),
                    context.data.display().to_string(),
                    "serve".to_string(),
                    "--run".to_string(),
                    run.id.to_string(),
                ],
            };
            let label = format!(
                "{} {}",
                job.id,
                time::folder_name(context.now, config.timezone)
            );
            let args = apps::agent(app, run.model.as_deref(), &sandbox, &server, &label);
            process::run(
                &Spec {
                    program,
                    args,
                    cwd: run.folder.clone(),
                    env,
                    stdin: Some(text),
                },
                Output::File(log.to_path_buf()),
                limit,
            )?
        }
        Kind::Script => {
            let words = job
                .run
                .as_ref()
                .ok_or_else(|| Error::failed("A script job needs `run`."))?;
            process::run(
                &spec(context, folder, words, &folder.path, env, None)?,
                Output::File(log.to_path_buf()),
                limit,
            )?
        }
        Kind::External => {
            return Err(Error::failed(format!(
                "{} is external: it starts itself and records with `jethro record`",
                job.id
            )));
        }
    };
    Ok(Ended {
        code: done.code,
        timed_out: done.timed_out,
        settled: false,
    })
}

pub fn spec(
    context: &Context,
    folder: &Folder,
    words: &[String],
    cwd: &Path,
    mut env: std::collections::BTreeMap<String, String>,
    stdin: Option<String>,
) -> Result<Spec> {
    let (first, rest) = words
        .split_first()
        .map_or(("", &[][..]), |(first, rest)| (first.as_str(), rest));
    let program = if first == "jethro" {
        context.exe.clone()
    } else {
        folder.path.join(first)
    };
    let mut args: Vec<String> = Vec::new();
    if first == "jethro" {
        args.extend(["--data".to_string(), context.data.display().to_string()]);
    }
    args.extend(rest.iter().cloned());
    if first != "jethro" {
        tools::secrets_for(context, folder, &program, &mut env)?;
    }
    Ok(Spec {
        program,
        args,
        cwd: cwd.to_path_buf(),
        env,
        stdin,
    })
}

pub fn prompt(
    config: &Config,
    folder: &Folder,
    job: &Job,
    work: &Path,
    prepare: &Option<Vec<String>>,
    prepared: Option<&str>,
) -> Result<String> {
    let mut text = String::new();
    for rule in &folder.rules {
        let rules = std::fs::read_to_string(rule)
            .map_err(|_| Error::failed(format!("The rules file {} is missing.", rule.display())))?;
        text.push_str(rules.trim());
        text.push_str("\n\n");
    }
    let skills = skill_files(config, job)?;
    let dir = job.file.parent().unwrap_or(&folder.path);
    text.push_str(&format!(
        "# Your job: {}\n\nThis run is unattended: nobody can answer a question or approve anything until it's over. Its instructions follow, from {}; their links are relative to {}. Your working folder is {}.",
        job.id,
        job.file.display(),
        dir.display(),
        work.display()
    ));
    if !skills.is_empty() {
        let paths: Vec<String> = skills
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        text.push_str(&format!(" Its skills are {}.", paths.join(", ")));
    }
    text.push_str("\n\n");
    text.push_str(&job.body);
    if let (Some(words), Some(output)) = (prepare, prepared) {
        text.push_str(&format!(
            "\n\nJethro has already run `{}`:\n\n{output}",
            words.join(" ")
        ));
    }
    text.push('\n');
    Ok(text)
}

fn skill_files(config: &Config, job: &Job) -> Result<Vec<PathBuf>> {
    job.skills
        .iter()
        .map(|name| {
            config
                .skills
                .iter()
                .map(|dir| dir.join(name).join("SKILL.md"))
                .find(|path| path.is_file())
                .ok_or_else(|| Error::failed(format!("{}: no skill named {name}", job.id)))
        })
        .collect()
}

pub fn app_program(config: &Config, app: App) -> Result<PathBuf> {
    env::find(config, app.name()).ok_or_else(|| {
        Error::failed(format!(
            "{} isn't installed on Jethro's path ({}).",
            app.title(),
            config
                .path
                .iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })
}

/// The folders an app needs to read to run: its own folder and, when it's a link, the
/// deepest folder holding every step of the link to its release (a link may pass through
/// another, such as a `current` link to a versioned release). Never the home folder or
/// anything containing it, which the sandbox hides.
pub fn app_dirs(program: &Path, home: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(parent) = program.parent() {
        dirs.push(parent.to_path_buf());
    }
    if let Ok(resolved) = program.canonicalize()
        && resolved != program
    {
        let mut steps = vec![resolved];
        let mut at = program.to_path_buf();
        for _ in 0..10 {
            let Ok(target) = std::fs::read_link(&at) else {
                break;
            };
            at = match at.parent() {
                Some(parent) if target.is_relative() => parent.join(target),
                _ => target,
            };
            steps.push(at.clone());
        }
        let release = steps
            .iter()
            .filter_map(|step| step.parent().and_then(Path::parent))
            .map(Path::to_path_buf)
            .reduce(|shared, next| common(&shared, &next));
        if let Some(release) = release
            && !dirs.iter().any(|dir| release.starts_with(dir))
        {
            dirs.push(release);
        }
    }
    dirs.retain(|dir| dir.parent().is_some() && !home.starts_with(dir));
    dirs
}

fn common(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x)
        .collect()
}

pub fn sandbox(
    context: &Context,
    config: &Config,
    folder: &Folder,
    work: &Path,
    program: &Path,
) -> Sandbox {
    let mut readable = vec![folder.path.clone()];
    readable.extend(config.skills.iter().filter(|dir| dir.is_dir()).cloned());
    readable.extend(config.path.iter().filter(|dir| dir.is_dir()).cloned());
    readable.extend(config.read.iter().filter(|dir| dir.exists()).cloned());
    readable.extend(app_dirs(program, &context.home));
    if let Some(dir) = context.exe.parent() {
        readable.push(dir.to_path_buf());
    }
    let mut unique = Vec::new();
    for path in readable {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    Sandbox {
        work: work.to_path_buf(),
        readable: unique,
        hidden: vec![context.home.clone(), context.data.clone()],
    }
}

fn reason(
    run: &Run,
    config: &Config,
    code: Option<i32>,
    timed_out: bool,
    text: &str,
) -> (Status, String) {
    let app = App::parse(&run.app);
    let title = app.map_or("The script", App::title);
    if timed_out {
        return (
            Status::Failed,
            format!("stopped after {} at the run limit", hours(config.run_limit)),
        );
    }
    if code == Some(0) {
        return (
            Status::Failed,
            "finished without recording a result".to_string(),
        );
    }
    match (app, apps::trouble(text)) {
        (Some(_), Some(Trouble::Limit(when))) => (
            Status::Waiting,
            match when {
                Some(when) => format!("{title}: usage limit reached, resets {when}"),
                None => format!("{title}: usage limit reached"),
            },
        ),
        (Some(app), Some(Trouble::SignedOut)) => (
            Status::Failed,
            format!("{title} is signed out. Run `{}`", apps::sign_in(app)),
        ),
        _ => (
            Status::Failed,
            match code {
                Some(code) => format!("{title} stopped with code {code}"),
                None => format!("{title} was stopped by a signal"),
            },
        ),
    }
}

fn hours(span: Duration) -> String {
    if span.num_minutes() % 60 == 0 {
        format!("{} hours", span.num_hours())
    } else {
        format!("{} minutes", span.num_minutes())
    }
}

fn deliver(
    context: &Context,
    conn: &Connection,
    config: &Config,
    folder: &Folder,
    job: &Job,
    id: i64,
) -> Result<()> {
    let run = runs::get(conn, id)?;
    let Some(words) = &job.deliver else {
        return Ok(());
    };
    let deliverable = matches!(
        run.status,
        Some(Status::Ok | Status::NeedsYou | Status::Failed)
    );
    if !run.live || !deliverable {
        return Ok(());
    }
    let env = env::for_job(
        context,
        config,
        &JobEnv {
            folder: &folder.path,
            job: &job.id,
            run: &run.folder,
            live: true,
        },
    );
    let body = run.view(config.timezone).to_string();
    let done = process::run(
        &spec(context, folder, words, &folder.path, env, Some(body))?,
        Output::Capture,
        std_duration(config.command_limit),
    )?;
    if !done.succeeded() {
        let summary = format!("couldn't deliver: {}", done.complaint());
        let summary: String = summary.chars().take(500).collect();
        runs::record(
            conn,
            id,
            Status::Failed,
            &summary,
            &run.outputs,
            Utc::now().max(context.now),
        )?;
    }
    Ok(())
}

pub fn std_duration(span: Duration) -> std::time::Duration {
    span.to_std().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_opens_the_home_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let release = root.join("home/.tool/releases/1.0/bin");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(release.join("tool"), "").unwrap();
        std::os::unix::fs::symlink(release.join("tool"), home.join("bin/tool")).unwrap();
        assert_eq!(
            app_dirs(&home.join("bin/tool"), &home),
            [home.join("bin"), root.join("home/.tool/releases/1.0")]
        );
        let standalone = root.join("home/.app/standalone");
        std::fs::create_dir_all(standalone.join("releases/2.0/bin")).unwrap();
        std::fs::write(standalone.join("releases/2.0/bin/app"), "").unwrap();
        std::os::unix::fs::symlink(standalone.join("releases/2.0"), standalone.join("current"))
            .unwrap();
        std::os::unix::fs::symlink(standalone.join("current/bin/app"), home.join("bin/app"))
            .unwrap();
        assert_eq!(
            app_dirs(&home.join("bin/app"), &home),
            [home.join("bin"), standalone]
        );
        std::fs::write(home.join("tool"), "").unwrap();
        assert_eq!(app_dirs(&home.join("tool"), &home), Vec::<PathBuf>::new());
        std::fs::write(root.join("tool"), "").unwrap();
        assert_eq!(app_dirs(&root.join("tool"), &home), Vec::<PathBuf>::new());
    }
}
