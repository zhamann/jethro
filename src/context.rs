use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use rusqlite::Connection;

use crate::config::Config;
use crate::db;
use crate::error::Result;

pub type ReadSecret = Box<dyn Fn() -> std::io::Result<String>>;

pub struct Context {
    pub data: PathBuf,
    pub now: DateTime<Utc>,
    pub zone: Tz,
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub exe: PathBuf,
    pub search_path: Vec<PathBuf>,
    pub environment: BTreeMap<String, String>,
    pub read_secret: ReadSecret,
}

impl Context {
    pub fn database(&self) -> PathBuf {
        self.data.join("jethro.db")
    }

    pub fn runs(&self) -> PathBuf {
        self.data.join("runs")
    }

    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }

    pub fn secrets(&self) -> PathBuf {
        self.data.join("secrets")
    }

    pub fn workdirs(&self) -> PathBuf {
        self.data.join("workdirs")
    }

    pub fn locks(&self) -> PathBuf {
        self.data.join("locks")
    }

    pub fn config_file(&self) -> PathBuf {
        self.data.join("config.toml")
    }

    pub fn config(&self) -> Result<Config> {
        Config::load(&self.config_file(), self.zone, &self.home)
    }

    pub fn open(&self) -> Result<Connection> {
        db::open(&self.database())
    }

    pub fn create(&self) -> Result<Connection> {
        db::create(&self.database())
    }

    pub fn expand(&self, path: &str) -> PathBuf {
        expand(&self.home, path)
    }

    pub fn find_program(&self, name: &str) -> Option<PathBuf> {
        self.search_path
            .iter()
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
    }
}

pub fn expand(home: &Path, path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if path == "~" => home.to_path_buf(),
        None => PathBuf::from(path),
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use chrono::TimeZone;

    pub fn context(data: &Path) -> Context {
        Context {
            data: data.to_path_buf(),
            now: Utc.with_ymd_and_hms(2026, 12, 7, 14, 0, 0).unwrap(),
            zone: chrono_tz::America::Chicago,
            home: data.join("home"),
            cwd: data.to_path_buf(),
            exe: PathBuf::from("/usr/local/bin/jethro"),
            search_path: Vec::new(),
            environment: BTreeMap::from([
                ("USER".to_string(), "sam".to_string()),
                ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ]),
            read_secret: Box::new(|| Ok("typed-secret".to_string())),
        }
    }
}
