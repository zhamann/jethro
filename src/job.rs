use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Duration;
use chrono_tz::Tz;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::App;
use crate::error::{Error, Result};
use crate::folder::{self, Effect, Folder};
use crate::schedule::Schedule;
use crate::span;

pub const FILE: &str = "AUTOMATION.md";
const SKIPPED: [&str; 3] = ["templates", "node_modules", "target"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Agent(App),
    Script,
    External,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Agent(app) => app.name(),
            Self::Script => "script",
            Self::External => "external",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Url,
    File,
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    pub kind: Kind,
    pub model: Option<String>,
    pub schedule: Schedule,
    pub schedule_text: String,
    pub late_after: Duration,
    pub done_when: String,
    pub evidence: Evidence,
    pub approval: String,
    pub commands: Vec<String>,
    pub prepare: Option<Vec<String>>,
    pub run: Option<Vec<String>>,
    pub workdir: Option<String>,
    pub skills: Vec<String>,
    pub review: Option<PathBuf>,
    pub reviewer: Option<App>,
    pub deliver: Option<Vec<String>>,
    pub quiet: bool,
    pub file: PathBuf,
    pub folder: PathBuf,
    pub body: String,
    pub sha256: String,
}

const FIELDS: [&str; 18] = [
    "id",
    "app",
    "model",
    "schedule",
    "late_after",
    "done_when",
    "evidence",
    "approval",
    "commands",
    "prepare",
    "run",
    "workdir",
    "skills",
    "review",
    "reviewer",
    "deliver",
    "quiet",
    "status",
];
const REQUIRED: [&str; 7] = [
    "id",
    "app",
    "schedule",
    "late_after",
    "done_when",
    "evidence",
    "approval",
];

impl Job {
    pub fn parse(
        file: &Path,
        folder: &Path,
        text: &str,
        zone: Tz,
    ) -> std::result::Result<Self, String> {
        let (header, body) = split(text).ok_or("missing the header between --- lines")?;
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        for line in header.lines() {
            let line = strip_comment(line);
            if line.trim().is_empty() {
                continue;
            }
            let (key, value) = line
                .split_once(':')
                .filter(|(key, _)| FIELDS.contains(key))
                .ok_or_else(|| format!("unknown header line `{line}`"))?;
            if key == "status" {
                return Err("`status` isn't a header field; switch jobs on and off with `jethro live` and `jethro off`".to_string());
            }
            if values
                .insert(key.to_string(), value.trim().to_string())
                .is_some()
            {
                return Err(format!("`{key}` appears twice"));
            }
        }
        let missing: Vec<&str> = REQUIRED
            .into_iter()
            .filter(|key| !values.contains_key(*key))
            .collect();
        if !missing.is_empty() {
            return Err(format!("the header needs {}", missing.join(", ")));
        }
        let get = |key: &str| values.get(key).cloned();
        let id = get("id").unwrap_or_default();
        if !folder::is_name(&id) {
            return Err(format!(
                "id `{id}` must be lowercase words joined by hyphens"
            ));
        }
        let kind =
            match get("app").unwrap_or_default().as_str() {
                "script" => Kind::Script,
                "external" => Kind::External,
                other => Kind::Agent(App::parse(other).ok_or_else(|| {
                    format!("app `{other}` isn't claude, codex, script or external")
                })?),
            };
        let schedule_text = get("schedule").unwrap_or_default();
        let schedule = Schedule::parse(&schedule_text, zone)?;
        let late_after = span::parse(&get("late_after").unwrap_or_default())
            .map_err(|why| format!("late_after: {why}"))?;
        let evidence = match get("evidence").unwrap_or_default().as_str() {
            "url" => Evidence::Url,
            "file" => Evidence::File,
            "none" => Evidence::Nothing,
            other => return Err(format!("evidence `{other}` isn't url, file or none")),
        };
        let command = |key: &str| -> std::result::Result<Option<Vec<String>>, String> {
            let Some(text) = get(key) else {
                return Ok(None);
            };
            let words = words(&text).ok_or_else(|| format!("{key}: unbalanced quotes"))?;
            match words.first().map(String::as_str) {
                None => Err(format!("{key} is empty")),
                Some("jethro") => Ok(Some(words)),
                Some(first) => {
                    folder::inside(folder, first).map_err(|why| format!("{key} {why}"))?;
                    Ok(Some(words))
                }
            }
        };
        let run = command("run")?;
        if (kind == Kind::Script) != run.is_some() {
            return Err("`run` names a script job's command; script jobs need one and other jobs can't have one".to_string());
        }
        let prepare = command("prepare")?;
        if kind == Kind::External && prepare.is_some() {
            return Err("an external job starts itself, so it has no `prepare`".to_string());
        }
        let reviewer = match get("reviewer") {
            Some(name) => Some(
                App::parse(&name)
                    .ok_or_else(|| format!("reviewer `{name}` isn't claude or codex"))?,
            ),
            None => None,
        };
        let review = match get("review") {
            Some(relative) => {
                let dir = file.parent().unwrap_or(folder);
                Some(folder::inside(dir, &relative).map_err(|why| format!("review {why}"))?)
            }
            None => None,
        };
        let quiet = match get("quiet").as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(other) => return Err(format!("quiet `{other}` isn't true or false")),
        };
        let names = |key: &str| -> std::result::Result<Vec<String>, String> {
            let items = list(&get(key).unwrap_or_else(|| "[]".to_string()))
                .ok_or_else(|| format!("{key} is a list like [a, b]"))?;
            match items.iter().find(|item| !folder::is_name(item)) {
                Some(bad) => Err(format!(
                    "{key}: `{bad}` must be lowercase words joined by hyphens"
                )),
                None => Ok(items),
            }
        };
        Ok(Self {
            id,
            kind,
            model: get("model"),
            schedule,
            schedule_text,
            late_after,
            done_when: get("done_when").unwrap_or_default(),
            evidence,
            approval: get("approval").unwrap_or_default(),
            commands: names("commands")?,
            prepare,
            run,
            workdir: get("workdir"),
            skills: names("skills")?,
            review,
            reviewer,
            deliver: command("deliver")?,
            quiet,
            file: file.to_path_buf(),
            folder: folder.to_path_buf(),
            body: body.trim().to_string(),
            sha256: hex(&Sha256::digest(text.as_bytes())),
        })
    }

    pub fn check(&self, folder: &Folder) -> std::result::Result<(), String> {
        for name in &self.commands {
            if !folder.commands.contains_key(name) {
                return Err(format!(
                    "commands names `{name}`, which isn't in {}",
                    folder::FILE
                ));
            }
        }
        if let Some(workdir) = &self.workdir
            && !folder.workdirs.contains(workdir)
        {
            return Err(format!(
                "workdir `{workdir}` isn't in {}'s workdirs",
                folder::FILE
            ));
        }
        if !matches!(self.kind, Kind::Agent(_))
            && (self.workdir.is_some() || !self.skills.is_empty() || self.review.is_some())
        {
            return Err("workdir, skills and review belong to claude and codex jobs".to_string());
        }
        Ok(())
    }

    pub fn tools<'a>(&self, folder: &'a Folder, effects: &[Effect]) -> Vec<&'a folder::Tool> {
        self.commands
            .iter()
            .filter_map(|name| folder.commands.get(name))
            .filter(|tool| effects.contains(&tool.effect))
            .collect()
    }

    pub fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "app": self.kind.name(),
            "schedule": self.schedule_text,
            "done_when": self.done_when,
            "approval": self.approval,
            "folder": self.folder.display().to_string(),
            "file": self.file.display().to_string(),
        })
    }
}

pub struct Found {
    pub folder: Folder,
    pub jobs: Vec<Job>,
}

pub fn discover(folders: &[PathBuf], zone: Tz) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    for path in folders {
        let folder = Folder::load(path)?;
        let mut jobs = Vec::new();
        for file in files(path)? {
            let text = std::fs::read_to_string(&file)?;
            let job = Job::parse(&file, path, &text, zone)
                .and_then(|job| job.check(&folder).map(|()| job))
                .map_err(|message| Error::failed(format!("{}: {message}", file.display())))?;
            if let Some(other) = seen.insert(job.id.clone(), file.clone()) {
                return Err(Error::failed(format!(
                    "{}: id {} is already used by {}",
                    file.display(),
                    job.id,
                    other.display()
                )));
            }
            jobs.push(job);
        }
        found.push(Found { folder, jobs });
    }
    Ok(found)
}

fn files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type()?;
            if kind.is_dir() && !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
                pending.push(entry.path());
            } else if kind.is_file() && name == FILE {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    Ok(found)
}

fn split(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest
        .find("\n---\n")
        .or_else(|| rest.strip_suffix("\n---").map(|header| header.len()))?;
    let body = rest.get(end + 5..).unwrap_or_default();
    Some((&rest[..end], body))
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    (1..bytes.len())
        .find(|&i| bytes[i] == b'#' && bytes[i - 1].is_ascii_whitespace())
        .map_or(line, |i| line[..i].trim_end())
}

fn list(text: &str) -> Option<Vec<String>> {
    let inner = text.strip_prefix('[')?.strip_suffix(']')?;
    Some(
        inner
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect(),
    )
}

pub fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current: Option<String> = None;
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.get_or_insert_with(String::new).push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                current.get_or_insert_with(String::new);
            }
            (None, c) if c.is_whitespace() => words.extend(current.take()),
            (None, c) => current.get_or_insert_with(String::new).push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    words.extend(current);
    Some(words)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub const TEMPLATE: &str = r#"---
id: ID
app: claude
schedule: Mon 09:00
late_after: 4h
done_when: what exists when it's finished
evidence: file
approval: none
commands: []
---
# NAME

## Goal

The result, and who it's for.

## Work

The steps that matter. Describe the outcome, not every motion.

## Finish

Use the `record` tool with `ok`, a one-line summary and the file you produced. If you can't finish, record `failed` or `needs_you` with why.

## Limits

What it must never do.
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::Chicago;

    const GOOD: &str = "---\nid: weekly-brief\napp: claude\nschedule: Mon 05:00   # early\nlate_after: 4h\ndone_when: the brief is out\nevidence: file\napproval: none\ncommands: [feeds, publish]\nprepare: bin/feeds digest \"this week\"\nreview: review.md\n---\n# Weekly brief\n\nDo it.\n";

    fn parse(text: &str) -> std::result::Result<Job, String> {
        Job::parse(
            Path::new("/jobs/news/brief/AUTOMATION.md"),
            Path::new("/jobs"),
            text,
            Chicago,
        )
    }

    #[test]
    fn reads_a_header_and_its_instructions() {
        let job = parse(GOOD).unwrap();
        assert_eq!(job.id, "weekly-brief");
        assert_eq!(job.kind, Kind::Agent(App::Claude));
        assert_eq!(job.schedule_text, "Mon 05:00");
        assert_eq!(job.late_after, Duration::hours(4));
        assert_eq!(job.commands, ["feeds", "publish"]);
        assert_eq!(job.prepare.unwrap(), ["bin/feeds", "digest", "this week"]);
        assert_eq!(
            job.review.unwrap(),
            PathBuf::from("/jobs/news/brief/review.md")
        );
        assert_eq!(job.body, "# Weekly brief\n\nDo it.");
        assert_eq!(job.sha256.len(), 64);
        assert!(parse(&TEMPLATE.replace("ID", "a-job").replace("NAME", "A job")).is_ok());
    }

    #[test]
    fn refuses_a_bad_header() {
        let cases = [
            (
                GOOD.replace("id: weekly-brief\n", ""),
                "the header needs id",
            ),
            (GOOD.replace("app: claude", "app: gemini"), "app `gemini`"),
            (
                GOOD.replace("evidence: file", "evidence: pdf"),
                "evidence `pdf`",
            ),
            (
                GOOD.replace("approval: none", "approval: none\nstatus: live"),
                "`status` isn't",
            ),
            (
                GOOD.replace("approval: none", "approval: none\ncolour: red"),
                "unknown header line",
            ),
            (
                GOOD.replace("prepare: bin/feeds", "prepare: ../bin/feeds"),
                "prepare `../bin/feeds`",
            ),
            (GOOD.replace("Mon 05:00", "Mon 5am"), "schedule"),
            (
                GOOD.replace("id: weekly-brief", "id: Weekly"),
                "id `Weekly`",
            ),
            (GOOD.replace("app: claude", "app: script"), "`run` names"),
            (GOOD.replace("---\nid", "id"), "missing the header"),
        ];
        for (text, start) in cases {
            let error = parse(&text).unwrap_err();
            assert!(error.contains(start), "{error}");
        }
    }

    #[test]
    fn splits_command_words_like_a_shell() {
        assert_eq!(words("a 'b c' \"d\"").unwrap(), ["a", "b c", "d"]);
        assert_eq!(words("a ''").unwrap(), ["a", ""]);
        assert!(words("a 'b").is_none());
    }
}
