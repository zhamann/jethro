use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;

use crate::error::{Error, Result};
use crate::store::{Settings, Store};

const PASSED: [&str; 5] = ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG"];
const SYSTEM_PATH: [&str; 6] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
];

pub struct Context {
    pub data: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub exe: PathBuf,
    pub zone: Tz,
    pub clock: fn() -> DateTime<Utc>,
    pub environment: BTreeMap<String, String>,
}

impl Context {
    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    pub fn lock(&self) -> PathBuf {
        self.data.join("lock")
    }

    pub fn job_locks(&self) -> PathBuf {
        self.data.join("locks")
    }

    pub fn job_lock(&self, job: &str) -> PathBuf {
        self.job_locks().join(job)
    }

    pub fn runs(&self) -> PathBuf {
        self.data.join("runs")
    }

    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }

    pub fn exposed_by(&self, folder: &Path) -> Option<&'static str> {
        [
            (&self.home, "your whole home folder"),
            (&self.data, "Jethro's data folder"),
        ]
        .into_iter()
        .find(|(hidden, _)| hidden.starts_with(folder))
        .map(|(_, name)| name)
    }

    pub fn store(&self) -> Result<Store> {
        Store::open(&self.data.join("jethro.db"))
    }

    pub fn installed(&self) -> Result<(Store, Settings)> {
        let nothing = || {
            Error::failed("No jobs are installed. Run `jethro install PATH` with your jobs.toml.")
        };
        if !self.data.join("jethro.db").is_file() {
            return Err(nothing());
        }
        let store = self.store()?;
        let settings = store.settings()?.ok_or_else(nothing)?;
        Ok((store, settings))
    }

    fn usual_path(&self) -> Vec<PathBuf> {
        self.exe
            .parent()
            .map(Path::to_path_buf)
            .into_iter()
            .chain([self.home.join(".local/bin")])
            .chain(SYSTEM_PATH.map(PathBuf::from))
            .collect()
    }

    pub fn callers_path(&self) -> Vec<PathBuf> {
        match self.environment.get("PATH") {
            Some(path) => std::env::split_paths(path)
                .filter(|dir| dir.is_absolute())
                .collect(),
            None => self.usual_path(),
        }
    }

    pub fn script_environment(&self) -> BTreeMap<String, String> {
        self.small_environment(&self.usual_path())
    }

    pub fn agent_environment(&self) -> BTreeMap<String, String> {
        self.small_environment(&self.callers_path())
    }

    fn small_environment(&self, path: &[PathBuf]) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = PASSED
            .iter()
            .filter_map(|name| {
                let value = self.environment.get(*name)?;
                Some((name.to_string(), value.clone()))
            })
            .collect();
        env.insert("HOME".to_string(), self.home.display().to_string());
        env.entry("LANG".to_string())
            .or_insert_with(|| "en_US.UTF-8".to_string());
        for (name, other) in [("USER", "LOGNAME"), ("LOGNAME", "USER")] {
            if let Some(value) = env.get(other).cloned() {
                env.entry(name.to_string()).or_insert(value);
            }
        }
        let mut dirs: Vec<String> = Vec::new();
        for dir in path {
            let dir = dir.display().to_string();
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        env.insert("PATH".to_string(), dirs.join(":"));
        env
    }
}
