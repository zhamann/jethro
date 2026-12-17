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

    pub fn search_path(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for dir in self
            .exe
            .parent()
            .map(Path::to_path_buf)
            .into_iter()
            .chain([self.home.join(".local/bin")])
            .chain(SYSTEM_PATH.map(PathBuf::from))
        {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs
    }

    pub fn small_environment(&self) -> BTreeMap<String, String> {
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
        let path: Vec<String> = self
            .search_path()
            .iter()
            .map(|dir| dir.display().to_string())
            .collect();
        env.insert("PATH".to_string(), path.join(":"));
        env
    }
}
