use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

const POLL: Duration = Duration::from_millis(100);

static STOP: AtomicBool = AtomicBool::new(false);

pub struct Spec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub stdin: String,
    pub log: PathBuf,
    pub shown: Shown,
    pub limit: Option<Duration>,
    pub grace: Duration,
}

#[derive(Clone, Copy)]
pub enum Shown {
    InLog,
    InTerminal,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Exited(i32),
    Killed(i32),
    Stopped,
    OutOfTime(Duration),
}

impl From<ExitStatus> for Ended {
    fn from(status: ExitStatus) -> Self {
        match status.code() {
            Some(code) => Self::Exited(code),
            None => Self::Killed(status.signal().unwrap_or_default()),
        }
    }
}

extern "C" fn note_stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

pub fn listen_for_stop() {
    let handler = note_stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // WARNING: a signal handler may only do async-signal-safe work, such as setting an atomic.
        unsafe { libc::signal(signal, handler) };
    }
}

pub fn is_stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub fn run(spec: &Spec) -> Result<Ended> {
    let log = File::options().create(true).append(true).open(&spec.log)?;
    let mut shown = match spec.shown {
        Shown::InTerminal => Some(File::open(&spec.log)?),
        Shown::InLog => None,
    };
    let mut child = Command::new(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(&spec.env)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .map_err(|error| {
            Error::failed(format!(
                "Couldn't start {}: {error}.",
                spec.program.display()
            ))
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        let text = spec.stdin.clone();
        thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let began = Instant::now();
    loop {
        let status = child.try_wait()?;
        if let Some(file) = &mut shown {
            show(file)?;
        }
        if let Some(status) = status {
            end_group(&mut child, spec.grace);
            return Ok(status.into());
        }
        if is_stopping() {
            end_group(&mut child, spec.grace);
            return Ok(Ended::Stopped);
        }
        if let Some(limit) = spec.limit.filter(|limit| began.elapsed() > *limit) {
            end_group(&mut child, spec.grace);
            return Ok(Ended::OutOfTime(limit));
        }
        thread::sleep(POLL);
    }
}

fn show(file: &mut File) -> Result<()> {
    let mut new = Vec::new();
    file.read_to_end(&mut new)?;
    let mut stdout = std::io::stdout();
    stdout.write_all(&new)?;
    stdout.flush()?;
    Ok(())
}

fn end_group(child: &mut Child, grace: Duration) {
    let Ok(group) = libc::pid_t::try_from(child.id()) else {
        return;
    };
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        // WARNING: killpg signals the whole group the child leads; never pass 0 or our own group.
        if unsafe { libc::killpg(group, signal) } != 0 {
            return;
        }
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            let _ = child.try_wait();
            if unsafe { libc::killpg(group, 0) } != 0 {
                return;
            }
            thread::sleep(POLL);
        }
    }
}

pub fn tail(path: &Path, most: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(most);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(dir: &Path, script: &str) -> Spec {
        Spec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_string(), script.to_string()],
            cwd: dir.to_path_buf(),
            env: BTreeMap::from([("GREETING".to_string(), "hi".to_string())]),
            stdin: "from stdin".to_string(),
            log: dir.join("log"),
            shown: Shown::InLog,
            limit: None,
            grace: Duration::from_secs(5),
        }
    }

    #[test]
    fn logs_output_with_only_the_given_environment() {
        let dir = tempfile::tempdir().unwrap();
        let script = "cat; echo \" $GREETING ${HOME:-none}\"; echo oops >&2; exit 3";
        assert_eq!(run(&shell(dir.path(), script)).unwrap(), Ended::Exited(3));
        assert_eq!(
            tail(&dir.path().join("log"), 100),
            "from stdin hi none\noops\n"
        );
    }

    #[test]
    fn ends_what_the_script_left_running() {
        let dir = tempfile::tempdir().unwrap();
        let script = "(sleep 1; touch late) & echo started";
        assert_eq!(run(&shell(dir.path(), script)).unwrap(), Ended::Exited(0));
        thread::sleep(Duration::from_secs(2));
        assert!(!dir.path().join("late").exists());
    }

    #[test]
    fn ends_everything_once_the_limit_passes() {
        let dir = tempfile::tempdir().unwrap();
        let limit = Duration::from_secs(1);
        let spec = Spec {
            limit: Some(limit),
            ..shell(dir.path(), "(sleep 3; touch late) & sleep 60")
        };
        let began = Instant::now();
        assert_eq!(run(&spec).unwrap(), Ended::OutOfTime(limit));
        assert!(began.elapsed() < Duration::from_secs(30));
        thread::sleep(Duration::from_secs(3));
        assert!(!dir.path().join("late").exists());
    }
}
