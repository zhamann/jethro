use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::apps;
use crate::command::{Command, Field, Input, Kind};
use crate::config::{App, Config};
use crate::context::Context;
use crate::env;
use crate::error::{Error, Result};
use crate::job::{Job, hex};
use crate::process::{self, Output, Spec};
use crate::runner;
use crate::runs::{self, Run};
use crate::{state, time};

const LIMIT_BYTES: u64 = 1_000_000;
const TIMEOUT: Duration = Duration::from_secs(1800);

/// How every reviewer answers, whatever the job's brief says.
const ANSWER: &str = "# How to answer

Judge the draft below against the brief above, checking its claims against their sources.

- `edits`: your own fixes. Each replaces `find`, text that appears exactly once in the draft, with `replace`. Fix everything you can this way.
- `findings`: each problem you couldn't fix with an edit, saying what's wrong and what would be right. Leave it empty when there are none. Never list what's already correct.
- `approved`: true when the draft, with your edits, is ready to go out.
- `research_complete`: false only if you couldn't reach the sources you needed to judge it.";

pub const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["approved","research_complete","findings","edits"],"properties":{"approved":{"type":"boolean","description":"The draft, with your edits, is ready to go out."},"research_complete":{"type":"boolean","description":"False only if you couldn't reach the sources you needed."},"findings":{"type":"array","items":{"type":"string"},"description":"Problems your edits couldn't fix. Empty when there are none; never what's correct."},"edits":{"type":"array","description":"Your own fixes.","items":{"type":"object","additionalProperties":false,"required":["find","replace"],"properties":{"find":{"type":"string","description":"Text that appears exactly once in the draft."},"replace":{"type":"string"}}}}}}"#;

#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub approved: bool,
    pub research_complete: bool,
    pub findings: Vec<String>,
    pub edits: Vec<Edit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub find: String,
    pub replace: String,
}

impl Decision {
    pub fn passes(&self) -> bool {
        self.approved && self.research_complete && self.findings.is_empty()
    }
}

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "review",
            "Have a draft in a run's folder independently reviewed by a fresh agent with only web search. Applies the reviewer's own fixes to the file.",
            review_command,
        )
        .keywords(&["check", "reviewer", "independent", "draft", "verify", "approve"])
        .field(Field::flag("run", Kind::Text, "The run's folder.").required())
        .field(Field::flag("file", Kind::Text, "The draft, in the run's folder.").required())
        .field(Field::flag("context", Kind::Repeated, "A file the reviewer should see alongside the draft. Repeat for each.")),
        Command::run(
            "approved",
            "Succeed only if this exact file passed an independent review. Run it before publishing.",
            approved_command,
        )
        .keywords(&["passed", "publish", "gate", "verify", "reviewed"])
        .field(Field::flag("run", Kind::Text, "The run's folder.").required())
        .field(Field::flag("file", Kind::Text, "The file to publish.").required()),
    ]
}

fn review_command(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let run = runs::by_folder(&conn, Path::new(input.required("run")))?;
    let (_, job) = state::find(context, &conn, &run.job)?;
    review(
        context,
        &conn,
        &config,
        &run,
        &job,
        input.required("file"),
        &input.list("context"),
    )
}

fn approved_command(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let run = runs::by_folder(&conn, Path::new(input.required("run")))?;
    let file = draft(&run, input.required("file"))?;
    let content = read_bounded(&file)?;
    if passed(&conn, &run, &file, &content)? {
        Ok(json!({ "approved": true, "file": file.display().to_string() }))
    } else {
        Err(Error::failed(
            "This exact draft hasn't passed an independent review.",
        ))
    }
}

pub fn draft(run: &Run, file: &str) -> Result<PathBuf> {
    let path = if Path::new(file).is_absolute() {
        PathBuf::from(file)
    } else {
        run.folder.join(file)
    };
    let folder = run.folder.canonicalize().unwrap_or(run.folder.clone());
    let resolved = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .map(|parent| parent.join(path.file_name().unwrap_or_default()))
        .unwrap_or(path.clone());
    if !resolved.starts_with(&folder) {
        return Err(Error::usage(format!(
            "{file} isn't in the run's folder, {}.",
            run.folder.display()
        )));
    }
    Ok(resolved)
}

fn read_bounded(path: &Path) -> Result<String> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| Error::failed(format!("Can't read {} as a regular file.", path.display())))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT_BYTES {
        return Err(Error::failed(format!(
            "{} must be a regular file under {LIMIT_BYTES} bytes.",
            path.display()
        )));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|_| Error::failed(format!("{} isn't text.", path.display())))?;
    Ok(text)
}

fn digest(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

struct Round {
    sha256: String,
    fixed: Option<String>,
    decision: Decision,
}

fn rounds(conn: &Connection, run: &Run, file: &Path) -> Result<Vec<Round>> {
    let mut statement = conn.prepare(
        "SELECT sha256, fixed_sha256, decision FROM reviews WHERE run_id = ?1 AND file = ?2 ORDER BY id",
    )?;
    let rows = statement.query_map(params![run.id, file.display().to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (sha256, fixed, decision) = row?;
        found.push(Round {
            sha256,
            fixed,
            decision: serde_json::from_str(&decision)?,
        });
    }
    Ok(found)
}

pub fn passed(conn: &Connection, run: &Run, file: &Path, content: &str) -> Result<bool> {
    let key = digest(content);
    Ok(rounds(conn, run, file)?.iter().any(|round| {
        round.decision.passes() && round.fixed.as_deref().unwrap_or(&round.sha256) == key
    }))
}

pub fn review(
    context: &Context,
    conn: &Connection,
    config: &Config,
    run: &Run,
    job: &Job,
    file: &str,
    extra: &[String],
) -> Result<Value> {
    let brief_path = job.review.as_ref().ok_or_else(|| {
        Error::failed(format!(
            "{} has no `review` brief, so it can't ask for a review.",
            job.id
        ))
    })?;
    let brief = std::fs::read_to_string(brief_path).map_err(|_| {
        Error::failed(format!(
            "The review brief {} is missing.",
            brief_path.display()
        ))
    })?;
    let path = draft(run, file)?;
    let content = read_bounded(&path)?;
    let key = digest(&content);
    let earlier = rounds(conn, run, &path)?;
    for round in &earlier {
        if round.sha256 == key {
            return Ok(shown(&round.decision, earlier.len(), false));
        }
        if round.fixed.as_deref() == Some(key.as_str()) && round.decision.passes() {
            let decision = Decision {
                edits: Vec::new(),
                ..round.decision.clone()
            };
            return Ok(shown(&decision, earlier.len(), false));
        }
    }
    if earlier.len() >= config.review_rounds as usize {
        return Err(Error::failed(format!(
            "{} reviews haven't approved this draft. Record the run as needs_you with what's unresolved.",
            earlier.len()
        )));
    }
    let mut prompt = format!(
        "{}\n\n{ANSWER}\n\n# The draft: {}\n\n<draft>\n{}\n</draft>\n",
        brief.trim(),
        path.file_name().unwrap_or_default().to_string_lossy(),
        content
    );
    for name in extra {
        let extra_path = draft(run, name)?;
        prompt.push_str(&format!(
            "\n# Context: {}\n\n<context>\n{}\n</context>\n",
            name,
            read_bounded(&extra_path)?
        ));
    }
    prompt.push_str(&history(&earlier));
    let app = job.reviewer.unwrap_or(config.review_app);
    let label = format!("{}-{}", run.id, earlier.len() + 1);
    let (mut decision, usage) = ask(context, config, app, &prompt, &label)?;
    if !decision.research_complete {
        return Err(Error::failed(format!(
            "The reviewer couldn't finish its research, which says nothing about the draft. Review again later. It found: {}",
            decision.findings.join("; ")
        )));
    }
    let mut fixed = None;
    if !decision.edits.is_empty() {
        match apply(
            &content,
            &decision.edits,
            path.extension().is_some_and(|ext| ext == "json"),
        ) {
            Ok(changed) => {
                std::fs::write(&path, &changed)?;
                fixed = Some(digest(&changed));
            }
            Err(problem) => {
                decision.approved = false;
                decision.findings.push(problem);
            }
        }
    }
    conn.execute(
        "INSERT INTO reviews (run_id, file, sha256, fixed_sha256, app, decision, usage, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            run.id,
            path.display().to_string(),
            key,
            fixed,
            app.name(),
            serde_json::to_string(&decision)?,
            usage.map(|usage| usage.to_string()),
            time::stamp(Utc::now().max(context.now)),
        ],
    )?;
    Ok(shown(&decision, earlier.len() + 1, fixed.is_some()))
}

fn shown(decision: &Decision, round: usize, fixed: bool) -> Value {
    json!({
        "approved": decision.passes(),
        "round": round,
        "findings": decision.findings,
        "fixes_applied": if fixed { decision.edits.len() } else { 0 },
        "edits": decision.edits,
    })
}

fn history(rounds: &[Round]) -> String {
    if rounds.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "\n# Earlier reviews of this draft\n\nThe draft has changed since these. Confirm each finding is resolved. Don't reopen a point an earlier review accepted unless it's wrong.\n".to_string(),
    ];
    for (number, round) in rounds.iter().enumerate() {
        lines.push(format!("Review {}:", number + 1));
        let mut found: Vec<String> = round.decision.findings.clone();
        found.extend(round.decision.edits.iter().map(|edit| {
            format!(
                "fixed by the reviewer: {:?} → {:?}",
                edit.find, edit.replace
            )
        }));
        if found.is_empty() {
            found.push("approved".to_string());
        }
        lines.extend(found.into_iter().map(|item| format!("- {item}")));
    }
    lines.join("\n")
}

pub fn apply(
    content: &str,
    edits: &[Edit],
    json_strings: bool,
) -> std::result::Result<String, String> {
    if json_strings && let Ok(mut value) = serde_json::from_str::<Value>(content) {
        for edit in edits {
            let mut count = 0;
            count_in(&value, &edit.find, &mut count);
            if count != 1 || edit.find.is_empty() {
                return Err(unapplied(edit, count));
            }
            replace_in(&mut value, edit);
        }
        return serde_json::to_string_pretty(&value).map_err(|error| error.to_string());
    }
    let mut text = content.to_string();
    for edit in edits {
        let count = if edit.find.is_empty() {
            0
        } else {
            text.matches(&edit.find).count()
        };
        if count != 1 {
            return Err(unapplied(edit, count));
        }
        text = text.replacen(&edit.find, &edit.replace, 1);
    }
    Ok(text)
}

fn unapplied(edit: &Edit, count: usize) -> String {
    format!(
        "The reviewer's fix didn't apply, because its text appears {count} times. Make it by hand: replace {:?} with {:?}",
        edit.find, edit.replace
    )
}

fn count_in(value: &Value, find: &str, count: &mut usize) {
    match value {
        Value::String(text) if !find.is_empty() => *count += text.matches(find).count(),
        Value::Array(items) => items.iter().for_each(|item| count_in(item, find, count)),
        Value::Object(map) => map.values().for_each(|item| count_in(item, find, count)),
        _ => {}
    }
}

fn replace_in(value: &mut Value, edit: &Edit) {
    match value {
        Value::String(text) if text.contains(&edit.find) => {
            *text = text.replacen(&edit.find, &edit.replace, 1);
        }
        Value::Array(items) => items.iter_mut().for_each(|item| replace_in(item, edit)),
        Value::Object(map) => map.values_mut().for_each(|item| replace_in(item, edit)),
        _ => {}
    }
}

fn ask(
    context: &Context,
    config: &Config,
    app: App,
    prompt: &str,
    label: &str,
) -> Result<(Decision, Option<Value>)> {
    let program = runner::app_program(config, app)?;
    let folder = context
        .data
        .join("tmp")
        .join(format!("review-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let schema = folder.join("schema.json");
    std::fs::write(&schema, SCHEMA)?;
    let model = config.app(app).review_model;
    let call = apps::reviewer(
        app,
        model.as_deref(),
        &schema,
        &folder,
        &runner::app_dirs(&program, &context.home),
    );
    let done = process::run(
        &Spec {
            program,
            args: call.args,
            cwd: folder.clone(),
            env: env::base(context, config),
            stdin: Some(prompt.to_string()),
        },
        Output::Capture,
        TIMEOUT,
    );
    let answer = done
        .as_ref()
        .ok()
        .and_then(|done| apps::review_answer(app, &done.stdout, call.answer.as_deref()));
    let _ = std::fs::remove_dir_all(&folder);
    let done = done?;
    if done.timed_out {
        return Err(Error::failed(
            "The reviewer didn't finish in 30 minutes. Review again.",
        ));
    }
    let Some(answer) = answer else {
        let text = format!("{}\n{}", done.stdout, done.stderr);
        return Err(match apps::trouble(&text) {
            Some(apps::Trouble::Limit(when)) => Error::failed(format!(
                "The {} reviewer hit a usage limit{}. Record the run as waiting with that reset time.",
                app.title(),
                when.map(|when| format!(", which resets {when}"))
                    .unwrap_or_default()
            )),
            Some(apps::Trouble::SignedOut) => Error::failed(format!(
                "The {} reviewer is signed out. Run `{}`.",
                app.title(),
                apps::sign_in(app)
            )),
            None => Error::failed(format!(
                "The {} reviewer failed: {}",
                app.title(),
                done.complaint()
            )),
        });
    };
    let decision: Decision = serde_json::from_value(answer).map_err(|_| {
        Error::failed("The reviewer's answer wasn't in the expected shape. Review again.")
    })?;
    Ok((decision, apps::usage(&done.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(find: &str, replace: &str) -> Edit {
        Edit {
            find: find.to_string(),
            replace: replace.to_string(),
        }
    }

    #[test]
    fn applies_edits_that_match_once() {
        assert_eq!(
            apply(
                "released in 2025, fixed in 2026",
                &[edit("2025", "2026")],
                false
            )
            .unwrap(),
            "released in 2026, fixed in 2026"
        );
        assert!(
            apply("a a", &[edit("a", "b")], false)
                .unwrap_err()
                .contains("appears 2 times")
        );
        assert!(apply("a", &[edit("", "b")], false).is_err());
    }

    #[test]
    fn edits_json_inside_its_strings() {
        let changed = apply(
            r#"{"title": "Old name", "old": 1}"#,
            &[edit("Old", "New")],
            true,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&changed).unwrap();
        assert_eq!(value["title"], "New name");
        assert_eq!(value["old"], 1);
    }

    #[test]
    fn approves_only_with_no_findings_and_finished_research() {
        let decision = Decision {
            approved: true,
            research_complete: true,
            findings: Vec::new(),
            edits: Vec::new(),
        };
        assert!(decision.passes());
        assert!(
            !Decision {
                findings: vec!["x".to_string()],
                ..decision.clone()
            }
            .passes()
        );
        assert!(
            !Decision {
                research_complete: false,
                ..decision
            }
            .passes()
        );
    }

    #[test]
    fn the_schema_matches_the_decision() {
        let schema: Value = serde_json::from_str(SCHEMA).unwrap();
        assert_eq!(schema["required"].as_array().unwrap().len(), 4);
    }
}
