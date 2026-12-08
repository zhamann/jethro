use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::context::Context;

const PASSED: [&str; 5] = ["HOME", "USER", "LOGNAME", "TMPDIR", "LANG"];

pub fn base(context: &Context, config: &Config) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for name in PASSED
        .iter()
        .copied()
        .chain(config.keep_env.iter().map(String::as_str))
    {
        if let Some(value) = context.environment.get(name) {
            env.insert(name.to_string(), value.clone());
        }
    }
    env.insert("HOME".to_string(), context.home.display().to_string());
    env.entry("LANG".to_string())
        .or_insert_with(|| "en_US.UTF-8".to_string());
    env.insert("PATH".to_string(), search_path(context, config));
    env.insert(
        "JETHRO_DATA".to_string(),
        context.data.display().to_string(),
    );
    env
}

pub fn search_path(context: &Context, config: &Config) -> String {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = context.exe.parent() {
        dirs.push(dir.to_path_buf());
    }
    for dir in &config.path {
        if !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    std::env::join_paths(&dirs)
        .map(|joined| joined.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub struct JobEnv<'a> {
    pub folder: &'a Path,
    pub job: &'a str,
    pub run: &'a Path,
    pub live: bool,
}

pub fn for_job(context: &Context, config: &Config, job: &JobEnv) -> BTreeMap<String, String> {
    let mut env = base(context, config);
    env.insert(
        "JETHRO_FOLDER".to_string(),
        job.folder.display().to_string(),
    );
    env.insert("JETHRO_JOB".to_string(), job.job.to_string());
    env.insert("JETHRO_RUN".to_string(), job.run.display().to_string());
    env.insert(
        "JETHRO_LIVE".to_string(),
        if job.live { "1" } else { "0" }.to_string(),
    );
    env
}

pub fn find(config: &Config, name: &str) -> Option<PathBuf> {
    config
        .path
        .iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::context;

    #[test]
    fn passes_only_what_runs_need() {
        let dir = tempfile::tempdir().unwrap();
        let mut context = context(dir.path());
        context
            .environment
            .insert("SECRET_TOKEN".to_string(), "x".to_string());
        context
            .environment
            .insert("SSH_AUTH_SOCK".to_string(), "/s".to_string());
        let config = Config::parse(
            "keep_env = [\"SSH_AUTH_SOCK\"]",
            context.zone,
            &context.home,
        )
        .unwrap();
        let env = for_job(
            &context,
            &config,
            &JobEnv {
                folder: Path::new("/jobs"),
                job: "brief",
                run: Path::new("/data/runs/brief/1"),
                live: false,
            },
        );
        assert_eq!(env["USER"], "sam");
        assert_eq!(env["SSH_AUTH_SOCK"], "/s");
        assert_eq!(env["JETHRO_LIVE"], "0");
        assert!(env["PATH"].starts_with("/usr/local/bin:"));
        assert!(!env.contains_key("SECRET_TOKEN"));
    }
}
