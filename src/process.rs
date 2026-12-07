use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

const TAIL: usize = 100_000;
const GRACE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);

pub struct Spec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub stdin: Option<String>,
}

pub enum Output {
    Capture,
    File(PathBuf),
}

#[derive(Debug)]
pub struct Finished {
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Finished {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    pub fn complaint(&self) -> String {
        let text = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        let tail: String = text
            .trim()
            .chars()
            .rev()
            .take(300)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        tail.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

pub fn run(spec: &Spec, output: Output, limit: Duration) -> Result<Finished> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(&spec.env)
        .process_group(0)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    match &output {
        Output::Capture => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        Output::File(path) => {
            let file = File::options().create(true).append(true).open(path)?;
            command.stdout(file.try_clone()?).stderr(file);
        }
    }
    let mut child = command.spawn().map_err(|error| {
        Error::failed(format!(
            "Couldn't start {}: {error}.",
            spec.program.display()
        ))
    })?;
    if let Some(text) = &spec.stdin
        && let Some(mut stdin) = child.stdin.take()
    {
        let text = text.clone();
        thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let stdout = child.stdout.take().map(reader);
    let stderr = child.stderr.take().map(reader);
    let (code, timed_out) = wait(&mut child, limit);
    let collect = |handle: Option<thread::JoinHandle<String>>| {
        handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default()
    };
    Ok(Finished {
        code,
        timed_out,
        stdout: collect(stdout),
        stderr: collect(stderr),
    })
}

pub fn spawn_detached(spec: &Spec) -> Result<()> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // WARNING: setsid runs between fork and exec, so it must stay a single async-signal-safe call.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn().map_err(|error| {
        Error::failed(format!(
            "Couldn't start {}: {error}.",
            spec.program.display()
        ))
    })?;
    Ok(())
}

fn reader<R: Read + Send + 'static>(mut source: R) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = source.read_to_end(&mut bytes);
        let start = bytes.len().saturating_sub(TAIL);
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    })
}

fn wait(child: &mut Child, limit: Duration) -> (Option<i32>, bool) {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                stop_group(child);
                return (status.code(), false);
            }
            Ok(None) if started.elapsed() >= limit => {
                stop_group(child);
                let status = child.wait().ok();
                return (status.and_then(|status| status.code()), true);
            }
            Ok(None) => thread::sleep(POLL),
            Err(_) => return (None, false),
        }
    }
}

/// Ends every process in the group the child leads: TERM, then KILL after a grace period.
/// It reaps the child while it waits, because on Linux an unreaped leader still counts as
/// a member of its group.
fn stop_group(child: &mut Child) {
    let Ok(group) = libc::pid_t::try_from(child.id()) else {
        return;
    };
    for signal in [libc::SIGTERM, libc::SIGKILL] {
        // WARNING: killpg signals the whole group the child leads; never pass 0 or our own group.
        if unsafe { libc::killpg(group, signal) } != 0 {
            return;
        }
        let deadline = Instant::now() + GRACE;
        while Instant::now() < deadline {
            let _ = child.try_wait();
            if unsafe { libc::killpg(group, 0) } != 0 {
                return;
            }
            thread::sleep(POLL);
        }
    }
}

pub fn tail(path: &Path, limit: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(limit);
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Spec {
        Spec {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_string(), script.to_string()],
            cwd: std::env::temp_dir(),
            env: BTreeMap::from([("GREETING".to_string(), "hi".to_string())]),
            stdin: Some("from stdin".to_string()),
        }
    }

    #[test]
    fn captures_output_with_only_the_given_environment() {
        let done = run(
            &shell("cat; echo \" $GREETING ${HOME:-none}\"; echo oops >&2; exit 3"),
            Output::Capture,
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(done.code, Some(3));
        assert_eq!(done.stdout, "from stdin hi none\n");
        assert_eq!(done.stderr, "oops\n");
        assert!(!done.succeeded());
    }

    #[test]
    fn stops_the_whole_group_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("late");
        let script = format!("(sleep 2; touch {}) & sleep 30", marker.display());
        let started = Instant::now();
        let done = run(&shell(&script), Output::Capture, Duration::from_millis(300)).unwrap();
        assert!(done.timed_out);
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_secs(3));
        assert!(!marker.exists());
    }

    #[test]
    fn writes_output_to_a_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("run.log");
        run(
            &shell("echo hello"),
            Output::File(log.clone()),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(tail(&log, 3), "lo\n");
    }
}
