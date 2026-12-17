use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::schedule::Schedule;

#[derive(Debug)]
pub struct Jobs {
    pub folder: PathBuf,
    pub on_failure: Option<String>,
    pub jobs: Vec<Job>,
}

#[derive(Debug)]
pub struct Job {
    pub name: String,
    pub schedule: Schedule,
    pub run: String,
}

#[derive(Deserialize)]
struct RawJob {
    schedule: String,
    run: String,
}

impl Jobs {
    pub fn load(file: &Path) -> Result<Self> {
        let wrong = |why: String| Error::failed(format!("{}: {why}", file.display()));
        let text = std::fs::read_to_string(file).map_err(|error| wrong(error.to_string()))?;
        let folder = file.parent().unwrap_or(Path::new("/"));
        Self::parse(folder, &text).map_err(wrong)
    }

    fn parse(folder: &Path, text: &str) -> std::result::Result<Self, String> {
        let mut table: BTreeMap<String, toml::Value> =
            toml::from_str(text).map_err(|error| error.to_string().trim().to_string())?;
        let on_failure = match table.remove("on_failure") {
            Some(toml::Value::String(command)) if !command.trim().is_empty() => Some(command),
            Some(_) => return Err("`on_failure` must be a command".to_string()),
            None => None,
        };
        let jobs = table
            .into_iter()
            .map(|(name, value)| job(&name, value).map_err(|why| format!("[{name}] {why}")))
            .collect::<std::result::Result<_, _>>()?;
        Ok(Self {
            folder: folder.to_path_buf(),
            on_failure,
            jobs,
        })
    }

    pub fn find(&self, name: &str) -> Result<&Job> {
        self.jobs
            .iter()
            .find(|job| job.name == name)
            .ok_or_else(|| {
                let names: Vec<&str> = self.jobs.iter().map(|job| job.name.as_str()).collect();
                Error::usage(format!(
                    "There's no job named {name}. The jobs are: {}.",
                    names.join(", ")
                ))
            })
    }
}

fn job(name: &str, value: toml::Value) -> std::result::Result<Job, String> {
    if !is_name(name) {
        return Err("must be named in lowercase words joined by hyphens".to_string());
    }
    let table = value
        .as_table()
        .ok_or("must be a table with `schedule` and `run`")?;
    if let Some(unknown) = table
        .keys()
        .find(|key| !["schedule", "run"].contains(&key.as_str()))
    {
        return Err(format!("has an unknown field `{unknown}`"));
    }
    let raw: RawJob = value
        .try_into()
        .map_err(|error: toml::de::Error| error.message().to_string())?;
    if raw.run.trim().is_empty() {
        return Err("`run` is empty".to_string());
    }
    Ok(Job {
        name: name.to_string(),
        schedule: Schedule::parse(&raw.schedule)?,
        run: raw.run,
    })
}

fn is_name(text: &str) -> bool {
    text.split('-').all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> std::result::Result<Jobs, String> {
        Jobs::parse(Path::new("/jobs"), text)
    }

    #[test]
    fn reads_jobs_and_the_failure_command() {
        let jobs = parse(
            "on_failure = \"bin/alert\"\n[weekly-brief]\nschedule = \"Mon 05:00\"\nrun = \"bin/brief --short\"\n",
        )
        .unwrap();
        assert_eq!(jobs.on_failure.as_deref(), Some("bin/alert"));
        assert_eq!(jobs.find("weekly-brief").unwrap().run, "bin/brief --short");
        assert!(jobs.find("other").is_err());
    }

    #[test]
    fn one_mistake_refuses_the_whole_file() {
        let good = "[good]\nschedule = \"Mon 05:00\"\nrun = \"true\"\n";
        for (bad, why) in [
            ("[Bad]\nschedule = \"Mon 05:00\"\nrun = \"x\"", "lowercase"),
            ("[bad]\nrun = \"x\"", "schedule"),
            ("[bad]\nschedule = \"Mon 05:00\"\nrun = \"\"", "empty"),
            ("[bad]\nschedule = \"Mun 05:00\"\nrun = \"x\"", "Mun"),
            (
                "[bad]\nschedule = \"Mon 05:00\"\nrun = \"x\"\nlate = 1",
                "late",
            ),
            ("[bad", "bad"),
        ] {
            let error = parse(&format!("{good}{bad}")).unwrap_err();
            assert!(error.contains(why), "{bad}: {error}");
        }
        assert!(parse(&format!("bad = 1\n{good}")).is_err());
    }
}
