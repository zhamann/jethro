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
    turn_on(context, every_minutes)?;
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
    turn_off(context)?;
    let locks = locks(context)?;
    for lock in &locks {
        if let Some(pid) = Lock::holder(lock)? {
            // WARNING: the pid comes from a lock that is still held, so it names a live Jethro.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    for lock in &locks {
        if !wait_until(|| Ok(Lock::take(lock)?.is_some()))? {
            return Err(Error::failed(
                "The schedule is off, but a running job hasn't ended.",
            ));
        }
    }
    runner::close_cut_off(context, &store)?;
    store.forget_waiting()?;
    Ok("The schedule is off.".to_string())
}

fn wait_until(mut done: impl FnMut() -> Result<bool>) -> Result<bool> {
    let deadline = Instant::now() + PATIENCE;
    while !done()? {
        if Instant::now() > deadline {
            return Ok(false);
        }
        thread::sleep(PAUSE);
    }
    Ok(true)
}

fn turn_on(context: &Context, every_minutes: u32) -> Result<()> {
    let log = context.logs().join("tick.log");
    let tick = Tick {
        exe: &context.exe,
        data: &context.data,
        log: &log,
        every_minutes,
    };
    if !cfg!(target_os = "macos") {
        return write_crontab(Some(tick.crontab_line()));
    }
    turn_off(context)?;
    let plist = plist(context);
    if let Some(folder) = plist.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(&plist, tick.launchd_agent())?;
    let plist = plist.display().to_string();
    checked("launchctl", &["bootstrap", &domain(), &plist], "")
}

fn turn_off(context: &Context) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return write_crontab(None);
    }
    let service = format!("{}/{LABEL}", domain());
    let is_loaded = || output("launchctl", &["print", &service], "").map(|print| print.is_ok());
    if is_loaded()? {
        checked("launchctl", &["bootout", &service], "")?;
        if !wait_until(|| is_loaded().map(|loaded| !loaded))? {
            return Err(Error::failed("The old schedule hasn't stopped."));
        }
    }
    match std::fs::remove_file(plist(context)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn plist(context: &Context) -> PathBuf {
    let folder = context.home.join("Library/LaunchAgents");
    folder.join(format!("{LABEL}.plist"))
}

fn domain() -> String {
    // WARNING: getuid is unsafe only because it is FFI; it can't fail.
    format!("gui/{}", unsafe { libc::getuid() })
}

fn write_crontab(tick: Option<String>) -> Result<()> {
    let lines = match output("crontab", &["-l"], "")? {
        Ok(lines) => lines,
        Err(complaint) if complaint.contains("no crontab") => String::new(),
        Err(complaint) => {
            return Err(Error::failed(format!(
                "Can't read your crontab: {complaint}"
            )));
        }
    };
    let others = lines.lines().filter(|line| !line.ends_with(MARK));
    let lines: Vec<&str> = others.chain(tick.as_deref()).chain([""]).collect();
    checked("crontab", &["-"], &lines.join("\n"))
}

struct Tick<'a> {
    exe: &'a Path,
    data: &'a Path,
    log: &'a Path,
    every_minutes: u32,
}

impl Tick<'_> {
    fn launchd_agent(&self) -> String {
        let [exe, data, log] = [self.exe, self.data, self.log].map(|path| {
            let text = path.display().to_string();
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        });
        let seconds = self.every_minutes * 60;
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
    fn crontab_line(&self) -> String {
        let [exe, data, log] = [self.exe, self.data, self.log].map(|path| {
            let text = path.display().to_string();
            format!("'{}'", text.replace('\'', r"'\''").replace('%', r"\%"))
        });
        let minutes = match self.every_minutes {
            1 => "*".to_string(),
            60 => "0".to_string(),
            minutes => format!("*/{minutes}"),
        };
        format!("{minutes} * * * * {exe} --data {data} tick >>{log} 2>&1 {MARK}")
    }
}

fn checked(program: &str, args: &[&str], stdin: &str) -> Result<()> {
    let complaint = output(program, args, stdin)?.err();
    complaint.map_or(Ok(()), |complaint| {
        Err(Error::failed(format!(
            "`{program} {}` failed: {complaint}",
            args.join(" ")
        )))
    })
}

fn output(
    program: &str,
    args: &[&str],
    stdin: &str,
) -> Result<std::result::Result<String, String>> {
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
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    Ok(if output.status.success() {
        Ok(text(&output.stdout))
    } else {
        Err(text(&output.stderr).trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_crontab_line_the_shell_reads_back() {
        let line = |every_minutes| {
            let tick = Tick {
                exe: Path::new("/opt/it's here/jethro"),
                data: Path::new("/data/100%"),
                log: Path::new("/data/tick.log"),
                every_minutes,
            };
            tick.crontab_line()
        };
        assert_eq!(
            line(5),
            r"*/5 * * * * '/opt/it'\''s here/jethro' --data '/data/100\%' tick >>'/data/tick.log' 2>&1 # jethro"
        );
        assert!(line(1).starts_with("* * * * * "));
        assert!(line(60).starts_with("0 * * * * "));
    }

    #[test]
    fn writes_a_launchd_agent() {
        let tick = Tick {
            exe: Path::new("/bin/jethro"),
            data: Path::new("/data/a & b"),
            log: Path::new("/data/tick.log"),
            every_minutes: 15,
        };
        let agent = tick.launchd_agent();
        assert!(agent.contains("<string>/data/a &amp; b</string>"));
        assert!(agent.contains("<integer>900</integer>"));
    }
}
