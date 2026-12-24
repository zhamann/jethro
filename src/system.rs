use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::context::Context;
use crate::error::{Error, Result};
use crate::jobs::Jobs;
use crate::lock::Lock;
use crate::runner;

const LABEL: &str = "jethro.tick";
const MARK: &str = "# jethro";
const PATIENCE: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(100);

pub fn install(context: &Context, path: &Path, every_minutes: u32) -> Result<String> {
    let given = context.cwd.join(path);
    let file = given
        .canonicalize()
        .map_err(|error| Error::usage(format!("Can't read {}: {error}.", path.display())))?;
    let jobs = Jobs::load(&file)?;
    if let Some(hidden) = context.exposed_by(&jobs.folder) {
        return Err(Error::failed(format!(
            "Agents can read the folder that holds {}, and it holds {hidden} too. Move the file to a folder of its own.",
            file.display()
        )));
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(context.logs())?;
    let _lock = Lock::take(&context.lock())?.ok_or_else(|| {
        Error::failed("Jobs are running. `jethro status` shows which. Try again when they finish.")
    })?;
    let store = context.store()?;
    store.install(
        &file,
        every_minutes,
        jobs.on_failure.as_deref(),
        context.now(),
    )?;
    Scheduler::here(context).turn_on(every_minutes)?;
    let count = match jobs.jobs.len() {
        1 => "1 job".to_string(),
        count => format!("{count} jobs"),
    };
    Ok(format!(
        "The schedule is on: {count} in {}, checked every {every_minutes}m.",
        file.display()
    ))
}

fn locks(context: &Context) -> Result<Vec<PathBuf>> {
    let mut locks = vec![context.lock()];
    if context.job_locks().is_dir() {
        for lock in std::fs::read_dir(context.job_locks())? {
            locks.push(lock?.path());
        }
    }
    Ok(locks)
}

pub fn uninstall(context: &Context) -> Result<String> {
    let (store, _) = context.installed()?;
    store.turn_off()?;
    Scheduler::here(context).turn_off()?;
    let locks = locks(context)?;
    for lock in &locks {
        if let Some(pid) = Lock::holder(lock)? {
            // WARNING: the pid comes from a lock that is still held, so it names a live Jethro.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    for lock in &locks {
        if wait_for(|| Lock::take(lock).transpose())
            .transpose()?
            .is_none()
        {
            return Err(Error::failed(
                "The schedule is off, but a running job hasn't ended.",
            ));
        }
    }
    runner::close_cut_off(context, &store)?;
    for run in store.unfinished()? {
        store.forget(run.id)?;
    }
    Ok("The schedule is off.".to_string())
}

fn wait_for<T>(mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = ready() {
            return Some(value);
        }
        if Instant::now() > deadline {
            return None;
        }
        thread::sleep(PAUSE);
    }
}

enum Scheduler {
    Launchd(Launchd),
    Cron(Cron),
}

struct Launchd {
    plist: PathBuf,
    exe: PathBuf,
    data: PathBuf,
    log: PathBuf,
}

struct Cron {
    exe: PathBuf,
    data: PathBuf,
    log: PathBuf,
}

impl Scheduler {
    fn here(context: &Context) -> Self {
        let exe = context.exe.clone();
        let data = context.data.clone();
        let log = context.logs().join("tick.log");
        if cfg!(target_os = "macos") {
            let plist = context
                .home
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist"));
            Self::Launchd(Launchd {
                plist,
                exe,
                data,
                log,
            })
        } else {
            Self::Cron(Cron { exe, data, log })
        }
    }

    fn turn_on(&self, every_minutes: u32) -> Result<()> {
        match self {
            Self::Launchd(launchd) => launchd.turn_on(every_minutes),
            Self::Cron(cron) => cron.turn_on(every_minutes),
        }
    }

    fn turn_off(&self) -> Result<()> {
        match self {
            Self::Launchd(launchd) => launchd.turn_off(),
            Self::Cron(cron) => cron.turn_off(),
        }
    }
}

impl Launchd {
    fn turn_on(&self, every_minutes: u32) -> Result<()> {
        self.turn_off()?;
        if let Some(dir) = self.plist.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.plist, self.contents(every_minutes))?;
        let plist = self.plist.display().to_string();
        checked("launchctl", &["bootstrap", &domain(), &plist], "").map(|_| ())
    }

    fn turn_off(&self) -> Result<()> {
        let service = format!("{}/{LABEL}", domain());
        let loaded = || Ok(output("launchctl", &["print", &service], "")?.worked);
        if loaded()? {
            checked("launchctl", &["bootout", &service], "")?;
            wait_for(|| match loaded() {
                Ok(true) => None,
                Ok(false) => Some(Ok(())),
                Err(error) => Some(Err(error)),
            })
            .unwrap_or_else(|| Err(Error::failed("The old schedule hasn't stopped.")))?;
        }
        match std::fs::remove_file(&self.plist) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn contents(&self, every_minutes: u32) -> String {
        let xml = |path: &Path| {
            path.display()
                .to_string()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let seconds = every_minutes * 60;
        let (exe, data, log) = (xml(&self.exe), xml(&self.data), xml(&self.log));
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--data</string>
    <string>{data}</string>
    <string>tick</string>
  </array>
  <key>StartInterval</key>
  <integer>{seconds}</integer>
  <key>RunAtLoad</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#
        )
    }
}

fn domain() -> String {
    // WARNING: getuid is unsafe only because it is FFI; it can't fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

impl Cron {
    fn turn_on(&self, every_minutes: u32) -> Result<()> {
        let mut lines = others()?;
        lines.push(self.line(every_minutes));
        replace(&lines)
    }

    fn turn_off(&self) -> Result<()> {
        replace(&others()?)
    }

    fn line(&self, every_minutes: u32) -> String {
        let minutes = match every_minutes {
            1 => "*".to_string(),
            60 => "0".to_string(),
            minutes => format!("*/{minutes}"),
        };
        let quoted = |path: &Path| {
            let text = path.display().to_string();
            format!("'{}'", text.replace('\'', r"'\''").replace('%', r"\%"))
        };
        let (exe, data, log) = (quoted(&self.exe), quoted(&self.data), quoted(&self.log));
        format!("{minutes} * * * * {exe} --data {data} tick >>{log} 2>&1 {MARK}")
    }
}

fn others() -> Result<Vec<String>> {
    let listed = output("crontab", &["-l"], "")?;
    if !listed.worked && !listed.complaint.contains("no crontab") {
        return Err(Error::failed(format!(
            "Can't read your crontab: {}",
            listed.complaint
        )));
    }
    Ok(listed
        .text
        .lines()
        .filter(|line| !line.ends_with(MARK))
        .map(str::to_string)
        .collect())
}

fn replace(lines: &[String]) -> Result<()> {
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    checked("crontab", &["-"], &text).map(|_| ())
}

struct Output {
    worked: bool,
    text: String,
    complaint: String,
}

fn checked(program: &str, args: &[&str], stdin: &str) -> Result<Output> {
    let output = output(program, args, stdin)?;
    if output.worked {
        return Ok(output);
    }
    Err(Error::failed(format!(
        "`{program} {}` failed: {}",
        args.join(" "),
        output.complaint
    )))
}

fn output(program: &str, args: &[&str], stdin: &str) -> Result<Output> {
    let failed = |error: std::io::Error| Error::failed(format!("Can't run {program}: {error}."));
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(stdin.as_bytes()).map_err(failed)?;
    }
    let output = child.wait_with_output().map_err(failed)?;
    Ok(Output {
        worked: output.status.success(),
        text: String::from_utf8_lossy(&output.stdout).into_owned(),
        complaint: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_crontab_line_the_shell_reads_back() {
        let cron = Cron {
            exe: "/opt/it's here/jethro".into(),
            data: "/data/100%".into(),
            log: "/data/tick.log".into(),
        };
        assert_eq!(
            cron.line(5),
            r"*/5 * * * * '/opt/it'\''s here/jethro' --data '/data/100\%' tick >>'/data/tick.log' 2>&1 # jethro"
        );
        assert!(cron.line(1).starts_with("* * * * * "));
        assert!(cron.line(60).starts_with("0 * * * * "));
    }

    #[test]
    fn writes_a_launchd_agent() {
        let launchd = Launchd {
            plist: "/unused".into(),
            exe: "/bin/jethro".into(),
            data: "/data/a & b".into(),
            log: "/data/tick.log".into(),
        };
        let contents = launchd.contents(15);
        assert!(contents.contains("<string>/data/a &amp; b</string>"));
        assert!(contents.contains("<integer>900</integer>"));
    }
}
