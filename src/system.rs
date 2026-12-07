use std::path::{Path, PathBuf};

use rusqlite::params;
use serde_json::{Value, json};

use crate::apps::{self, Trouble};
use crate::command::{Command, Field, Input, Kind};
use crate::config::{App, Config};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::folder::Effect;
use crate::job::Kind as JobKind;
use crate::process::{self, Output, Spec};
use crate::runner;
use crate::secrets::{self, CANARY};
use crate::{env, files, runs, state, time};

const LABEL: &str = "jethro.tick";
const UNIT: &str = "jethro-tick";
const APP_LIMIT: std::time::Duration = std::time::Duration::from_secs(300);
const STATUS_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "install",
            "Set up the operating system schedule that runs `jethro tick` every five minutes (launchd on macOS, a systemd user timer on Linux), and the sandbox canary.",
            install,
        )
        .keywords(&["scheduler", "launchd", "systemd", "timer", "setup", "enable", "cron"]),
        Command::run("uninstall", "Remove the schedule that runs `jethro tick`. Jobs, runs and secrets stay.", uninstall)
            .keywords(&["scheduler", "remove", "disable", "stop"]),
        Command::run(
            "check",
            "Whether each app is installed and signed in, the tick is running, the sandbox works here, the secret store answers, and every skill and secret a job names exists.",
            check,
        )
        .keywords(&["doctor", "health", "verify", "setup", "signed", "ready"]),
        Command::run(
            "ping",
            "Send one tiny request to an app, to start its usage window at a time you choose.",
            ping,
        )
        .keywords(&["usage", "window", "limit", "warm", "reset"])
        .field(Field::positional("app", Kind::Choice(&["claude", "codex"]), "claude or codex.")),
        Command::run(
            "sandbox-check",
            "Run from an agent's shell: exits 1 if the shell can read Jethro's secrets or write its data, which means it isn't sandboxed.",
            sandbox_check,
        )
        .keywords(&["sandbox", "isolated", "safe", "verify"]),
    ]
}

/// What installing writes and runs, so tests can read it without touching the real scheduler.
struct Plan {
    files: Vec<(PathBuf, String)>,
    install: Vec<Vec<String>>,
    uninstall: Vec<Vec<String>>,
}

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn plan(context: &Context) -> Plan {
    let exe = context.exe.display().to_string();
    let data = context.data.display().to_string();
    if cfg!(target_os = "macos") {
        let path = context
            .home
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"));
        let log = context.logs().join("tick.log").display().to_string();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>--data</string>
    <string>{}</string>
    <string>tick</string>
  </array>
  <key>StartInterval</key>
  <integer>300</integer>
  <key>RunAtLoad</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
            xml(&exe),
            xml(&data),
            xml(&log),
            xml(&log)
        );
        let domain = format!("gui/{}", unsafe { libc::getuid() });
        let plist_path = path.display().to_string();
        Plan {
            files: vec![(path, plist)],
            install: vec![words(&["launchctl", "bootstrap", &domain, &plist_path])],
            uninstall: vec![words(&[
                "launchctl",
                "bootout",
                &format!("{domain}/{LABEL}"),
            ])],
        }
    } else {
        let dir = context.home.join(".config/systemd/user");
        let service = format!(
            "[Unit]\nDescription=Jethro's tick: start the jobs that are due\n\n[Service]\nType=oneshot\nExecStart=\"{exe}\" --data \"{data}\" tick\n# Runs the tick starts keep going after it exits.\nKillMode=process\n"
        );
        let timer = "[Unit]\nDescription=Run Jethro's tick every five minutes\n\n[Timer]\nOnCalendar=*:0/5\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n".to_string();
        let user = context.environment.get("USER").cloned().unwrap_or_default();
        Plan {
            files: vec![
                (dir.join(format!("{UNIT}.service")), service),
                (dir.join(format!("{UNIT}.timer")), timer),
            ],
            install: vec![
                words(&["systemctl", "--user", "daemon-reload"]),
                words(&[
                    "systemctl",
                    "--user",
                    "enable",
                    "--now",
                    &format!("{UNIT}.timer"),
                ]),
                words(&["loginctl", "enable-linger", &user]),
            ],
            uninstall: vec![words(&[
                "systemctl",
                "--user",
                "disable",
                "--now",
                &format!("{UNIT}.timer"),
            ])],
        }
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn system(command: &[String]) -> Result<()> {
    let output = std::process::Command::new(&command[0])
        .args(&command[1..])
        .output()
        .map_err(|error| Error::failed(format!("Couldn't run {}: {error}.", command[0])))?;
    if output.status.success() {
        return Ok(());
    }
    Err(Error::failed(format!(
        "`{}` failed: {}",
        command.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

fn install(context: &Context, _: &Input) -> Result<Value> {
    context.create()?;
    secrets::ensure_canary(context)?;
    if context
        .exe
        .components()
        .any(|part| part.as_os_str() == "target")
    {
        return Err(Error::failed(format!(
            "{} looks like a build in progress. Install Jethro (`cargo install --path .` or a release) and run its `jethro install`, so the schedule doesn't point at a build folder.",
            context.exe.display()
        )));
    }
    let plan = plan(context);
    for command in &plan.uninstall {
        let _ = system(command);
    }
    for (path, contents) in &plan.files {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, contents)?;
    }
    std::fs::create_dir_all(context.logs())?;
    for command in &plan.install {
        system(command)?;
    }
    Ok(json!({
        "installed": plan.files.iter().map(|(path, _)| path.display().to_string()).collect::<Vec<_>>(),
        "runs": format!("{} --data {} tick", context.exe.display(), context.data.display()),
        "every": "5 minutes",
    }))
}

fn uninstall(context: &Context, _: &Input) -> Result<Value> {
    let plan = plan(context);
    for command in &plan.uninstall {
        let _ = system(command);
    }
    let mut removed = Vec::new();
    for (path, _) in &plan.files {
        if std::fs::remove_file(path).is_ok() {
            removed.push(path.display().to_string());
        }
    }
    if !cfg!(target_os = "macos") {
        let _ = system(&words(&["systemctl", "--user", "daemon-reload"]));
    }
    Ok(json!({ "removed": removed }))
}

fn app_spec(
    context: &Context,
    config: &Config,
    app: App,
    args: Vec<String>,
    cwd: &Path,
) -> Result<Spec> {
    Ok(Spec {
        program: runner::app_program(config, app)?,
        args,
        cwd: cwd.to_path_buf(),
        env: env::base(context, config),
        stdin: None,
    })
}

fn signed_in(context: &Context, config: &Config, app: App) -> Result<bool> {
    let spec = app_spec(context, config, app, apps::status(app), &context.data)?;
    let finished = process::run(&spec, Output::Capture, STATUS_LIMIT)?;
    Ok(apps::signed_in(app, &finished.stdout, finished.succeeded()))
}

fn check(context: &Context, _: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let mut problems: Vec<String> = Vec::new();
    let found = state::everything(&config, &conn)?;
    let jobs: Vec<_> = found
        .iter()
        .flat_map(|found| found.jobs.iter().map(move |job| (&found.folder, job)))
        .collect();

    let mut used: Vec<App> = jobs
        .iter()
        .filter_map(|(_, job)| match job.kind {
            JobKind::Agent(app) => Some(app),
            _ => None,
        })
        .chain(
            jobs.iter()
                .filter(|(_, job)| job.review.is_some())
                .map(|_| config.review_app),
        )
        .collect();
    used.sort_by_key(|app| app.name());
    used.dedup();
    let mut app_states = Vec::new();
    for app in App::ALL {
        let program = env::find(&config, app.name());
        let signed = program
            .as_ref()
            .map(|_| signed_in(context, &config, app).unwrap_or(false));
        if used.contains(&app) {
            match signed {
                None => problems.push(format!(
                    "{} isn't installed on Jethro's path, and a job uses it.",
                    app.title()
                )),
                Some(false) => problems.push(format!(
                    "{} is signed out. Run `{}`.",
                    app.title(),
                    apps::sign_in(app)
                )),
                Some(true) => {}
            }
        }
        app_states.push(json!({
            "app": app.name(),
            "program": program.map(|path| path.display().to_string()),
            "signed_in": signed,
            "used": used.contains(&app),
        }));
    }

    let last_beat = conn
        .query_row("SELECT at FROM beats WHERE name = 'tick'", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .as_deref()
        .and_then(time::parse);
    let installed = plan(context).files.iter().all(|(path, _)| path.is_file());
    if !installed {
        problems.push(
            "The tick isn't installed, so nothing runs on schedule. Run `jethro install`."
                .to_string(),
        );
    } else if last_beat.is_none_or(|at| context.now - at > chrono::Duration::minutes(15)) {
        problems.push("The tick is installed but hasn't run in the last 15 minutes.".to_string());
    }

    let sandbox = if cfg!(target_os = "macos") {
        Path::new("/usr/bin/sandbox-exec").exists()
    } else {
        env::find(&config, "bwrap").is_some()
    };
    if !sandbox {
        problems.push(if cfg!(target_os = "macos") {
            "macOS's sandbox-exec is missing, so agents can't be sandboxed.".to_string()
        } else {
            "bubblewrap (bwrap) isn't installed, so agents can't be sandboxed. Install it from your distribution.".to_string()
        });
    }
    let canary = context.secrets().join(CANARY).is_file();
    if !canary {
        problems.push("The sandbox canary is missing, so `jethro sandbox-check` can't prove anything. Run `jethro install`.".to_string());
    }

    let temporary = temporary_dirs(context);
    for (what, path) in std::iter::once(("Jethro's data folder", context.data.clone())).chain(
        found
            .iter()
            .map(|found| ("The jobs folder", found.folder.path.clone())),
    ) {
        let path = files::resolve(&path);
        if temporary.iter().any(|dir| path.starts_with(dir)) {
            problems.push(format!(
                "{what} {} is inside a temporary folder, which agents' sandboxes may write to. Keep it elsewhere.",
                path.display()
            ));
        }
    }

    for (folder, job) in &jobs {
        for skill in &job.skills {
            if !config
                .skills
                .iter()
                .any(|dir| dir.join(skill).join("SKILL.md").is_file())
            {
                problems.push(format!(
                    "{} uses the skill {skill}, which isn't in any skills folder.",
                    job.id
                ));
            }
        }
        for tool in job.tools(folder, &[Effect::Read, Effect::Change, Effect::Contact]) {
            for name in tool.secrets.values() {
                if secrets::read(context, name).is_err() {
                    problems.push(format!(
                        "{}'s command {} needs the secret {name}. Store it with `jethro secret set {name}`.",
                        job.id, tool.name
                    ));
                }
            }
        }
    }
    problems.dedup();
    Ok(json!({
        "ok": problems.is_empty(),
        "problems": problems,
        "apps": app_states,
        "tick": { "installed": installed, "last": last_beat.map(|at| time::local(at, config.timezone)) },
        "sandbox": sandbox,
        "canary": canary,
        "jobs": jobs.len(),
    }))
}

/// Folders the apps' sandboxes let agents write to whatever their settings say.
fn temporary_dirs(context: &Context) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/tmp"), PathBuf::from("/var/tmp")];
    if let Some(dir) = context.environment.get("TMPDIR") {
        dirs.push(PathBuf::from(dir));
    }
    let mut resolved: Vec<PathBuf> = dirs.iter().map(|dir| files::resolve(dir)).collect();
    resolved.extend(dirs);
    resolved
}

fn ping(context: &Context, input: &Input) -> Result<Value> {
    let config = context.config()?;
    let app = App::parse(input.required("app"))
        .ok_or_else(|| Error::usage("The app is claude or codex."))?;
    let folder =
        context
            .data
            .join("tmp")
            .join(format!("ping-{}-{}", app.name(), std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let spec = app_spec(context, &config, app, apps::ping(app), &folder);
    let finished = spec.and_then(|spec| process::run(&spec, Output::Capture, APP_LIMIT));
    let _ = std::fs::remove_dir_all(&folder);
    let finished = finished?;
    if finished.succeeded() {
        return Ok(
            json!({ "app": app.name(), "pinged": true, "usage": apps::usage(&finished.stdout) }),
        );
    }
    let text = format!("{}\n{}", finished.stdout, finished.stderr);
    Err(Error::failed(match apps::trouble(&text) {
        Some(Trouble::Limit(Some(when))) => format!(
            "{} is at its usage limit, which resets {when}.",
            app.title()
        ),
        Some(Trouble::Limit(None)) => format!("{} is at its usage limit.", app.title()),
        Some(Trouble::SignedOut) => format!(
            "{} is signed out. Run `{}`.",
            app.title(),
            apps::sign_in(app)
        ),
        None if finished.timed_out => format!("{} didn't answer within five minutes.", app.title()),
        None => format!("{} failed: {}", app.title(), finished.complaint()),
    }))
}

fn sandbox_check(context: &Context, _: &Input) -> Result<Value> {
    let mut leaks = Vec::new();
    if std::fs::read(context.secrets().join(CANARY)).is_ok() {
        leaks.push("it can read Jethro's secrets");
    }
    let probe = context
        .data
        .join(format!(".sandbox-check-{}", std::process::id()));
    if files::write_new(&probe, "").unwrap_or(false) {
        let _ = std::fs::remove_file(&probe);
        leaks.push("it can write to Jethro's data folder");
    }
    if leaks.is_empty() {
        return Ok(json!({ "sandboxed": true }));
    }
    let detail = format!("This shell isn't sandboxed: {}.", leaks.join(", and "));
    if let Ok(conn) = context.open()
        && let Some(folder) = context.environment.get("JETHRO_RUN")
        && let Ok(run) = runs::by_folder(&conn, Path::new(folder))
    {
        conn.execute(
            "INSERT INTO sandbox_failures (run_id, job, at, detail) VALUES (?1, ?2, ?3, ?4)",
            params![run.id, run.job, time::stamp(context.now), detail],
        )?;
    }
    Err(Error::failed(format!(
        "{detail} Stop now, and record the run as failed."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use std::os::unix::fs::PermissionsExt;

    /// Puts fake `claude` and `codex` programs in the bench's bin and makes them Jethro's whole path.
    fn fake_apps(bench: &Bench, claude: &str, codex: &str) {
        let bin = bench.path("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (name, body) in [("claude", claude), ("codex", codex)] {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::create_dir_all(bench.path("data")).unwrap();
        std::fs::write(
            bench.path("data/config.toml"),
            format!("path = [\"{}\", \"/bin\", \"/usr/bin\"]\n", bin.display()),
        )
        .unwrap();
    }

    #[test]
    fn plans_the_schedule_without_touching_it() {
        let bench = Bench::new();
        let plan = plan(&bench.context());
        let (path, contents) = &plan.files[0];
        assert!(path.starts_with(bench.path("data/home")));
        assert!(contents.contains("/usr/local/bin/jethro"));
        assert!(contents.contains(&bench.path("data").display().to_string()));
        if cfg!(target_os = "macos") {
            assert!(contents.contains("<integer>300</integer>"));
            assert_eq!(plan.install[0][1], "bootstrap");
        } else {
            assert!(plan.files[0].1.contains("KillMode=process"));
            assert!(plan.files[1].1.contains("Persistent=true"));
            assert_eq!(plan.install[2], ["loginctl", "enable-linger", "sam"]);
        }
    }

    #[test]
    fn checks_sign_in_secrets_and_the_tick() {
        let bench = Bench::sample();
        fake_apps(
            &bench,
            "echo '{\"loggedIn\": false}'",
            "echo 'Logged in using ChatGPT'",
        );
        let toml = bench.path("jobs/jethro.toml");
        let text = std::fs::read_to_string(&toml).unwrap().replace(
            "effect = \"read\"",
            "effect = \"read\"\nsecrets = { FEED_TOKEN = \"feed-token\" }",
        );
        std::fs::write(&toml, text).unwrap();
        let config = bench.path("data/config.toml");
        let text = std::fs::read_to_string(&config).unwrap() + "\n[review]\napp = \"codex\"\n";
        std::fs::write(&config, text).unwrap();
        let checked = bench.ok(&["check"]);
        assert_eq!(checked["ok"], false);
        let problems = checked["problems"].to_string();
        assert!(
            problems.contains("Claude Code is signed out. Run `claude auth login`."),
            "{problems}"
        );
        assert!(problems.contains("jethro secret set feed-token"));
        assert!(problems.contains("The tick isn't installed"));
        assert!(problems.contains("The sandbox canary is missing"));
        assert!(!problems.contains("Codex"));
        assert_eq!(checked["apps"][1]["signed_in"], true);
        assert_eq!(checked["apps"][1]["used"], true);
    }

    #[test]
    fn ping_reports_usage_and_limits() {
        let bench = Bench::new();
        fake_apps(
            &bench,
            "echo '{\"type\":\"result\",\"usage\":{\"input_tokens\":3,\"output_tokens\":1}}'",
            "echo \"You've hit your usage limit. Try again at 3:05 PM.\" >&2; exit 1",
        );
        let pinged = bench.ok(&["ping", "claude"]);
        assert_eq!(pinged["usage"]["input_tokens"], 3);
        assert_eq!(
            bench.fails(&["ping", "codex"]).trim(),
            "Codex is at its usage limit, which resets 3:05 PM."
        );
        assert!(
            std::fs::read_dir(bench.path("data/tmp"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn sandbox_check_names_the_run_that_escaped() {
        let bench = Bench::sample();
        secrets::ensure_canary(&bench.context()).unwrap();
        let context = bench.context();
        let conn = context.open().unwrap();
        let config = context.config().unwrap();
        let (_, job) = state::find(&context, &conn, "weekly-brief").unwrap();
        let id = runner::queue(&context, &conn, &config, &job, None)
            .unwrap()
            .unwrap();
        let run = runs::get(&conn, id).unwrap();

        let mut inside = bench.context();
        inside
            .environment
            .insert("JETHRO_RUN".to_string(), run.folder.display().to_string());
        let error = sandbox_check(&inside, &Input::default()).unwrap_err();
        assert!(
            error
                .message()
                .contains("can read Jethro's secrets, and it can write")
        );
        let detail: String = conn
            .query_row(
                "SELECT detail FROM sandbox_failures WHERE run_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(detail.starts_with("This shell isn't sandboxed"));
    }
}
