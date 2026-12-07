use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use crate::command::{Command, Field, Input, Kind};
use crate::config::Config;
use crate::context::Context;
use crate::error::Result;
use crate::folder::Folder;
use crate::job::Job;
use crate::process::{self, Output, Spec};
use crate::runner::std_duration;
use crate::runs::{self, Run, Status};
use crate::{asks, env, state, time, tools};

/// A result counts for a slot from this long before it.
const EARLY: Duration = Duration::minutes(10);
/// The tick has stopped when it hasn't beaten for this long.
const STOPPED: Duration = Duration::minutes(15);
/// With no saved report, a report covers this long.
const DEFAULT_SPAN: Duration = Duration::hours(24);
const URL_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

pub fn command() -> Command {
    Command::run(
        "status",
        "The report: each live job's state for its latest slot, what's waiting for a person, sandbox failures, a stopped tick, checks, token usage and the next runs. Built from the database, without a model.",
        status,
    )
    .keywords(&["report", "morning", "daily", "health", "overview", "summary", "how"])
    .field(Field::flag(
        "save",
        Kind::Switch,
        "Store this report, so the next one covers what happened since.",
    ))
    .field(Field::flag("format", Kind::Choice(&["json", "markdown"]), "json (the default) or markdown."))
}

fn status(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let body = build(context, &conn, &config)?;
    if input.switch("save") {
        conn.execute(
            "INSERT INTO reports (at, body) VALUES (?1, ?2)",
            params![time::stamp(context.now), body.to_string()],
        )?;
    }
    Ok(match input.text("format") {
        Some("markdown") => Value::String(markdown(&body)),
        _ => body,
    })
}

pub fn build(context: &Context, conn: &Connection, config: &Config) -> Result<Value> {
    let zone = config.timezone;
    let since = conn
        .query_row("SELECT max(at) FROM reports", [], |row| {
            row.get::<_, Option<String>>(0)
        })?
        .as_deref()
        .and_then(time::parse)
        .unwrap_or(context.now - DEFAULT_SPAN);
    let found = state::everything(config, conn)?;
    let mut jobs = Vec::new();
    let mut next = Vec::new();
    let mut off = Vec::new();
    for job in found.iter().flat_map(|found| &found.jobs) {
        let switch = state::switch(conn, &job.id)?;
        let Some(live_since) = switch.live_since.filter(|_| switch.live) else {
            off.push(job.id.clone());
            continue;
        };
        if let Some(at) = job.schedule.next_due(context.now) {
            next.push(json!({ "job": job.id, "at": time::local(at, zone), "spoken": time::spoken(at, zone) }));
        }
        let owed_from = switch
            .schedule_since
            .map_or(live_since, |since| since.max(live_since));
        if let Some(entry) = judge(context, conn, config, job, owed_from, since)?
            && !(job.quiet
                && ["ok", "no_change", "scheduled"]
                    .contains(&entry["state"].as_str().unwrap_or_default()))
        {
            jobs.push(entry);
        }
    }
    next.sort_by(|a, b| a["at"].as_str().cmp(&b["at"].as_str()));
    let last_beat = conn
        .query_row("SELECT at FROM beats WHERE name = 'tick'", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .as_deref()
        .and_then(time::parse);
    Ok(json!({
        "at": time::local(context.now, zone),
        "since": time::local(since, zone),
        "tick": {
            "last": last_beat.map(|at| time::local(at, zone)),
            "stopped": last_beat.is_none_or(|at| context.now - at > STOPPED),
        },
        "jobs": jobs,
        "asks": asks::open(conn)?,
        "sandbox_failures": sandbox_failures(conn, since, zone)?,
        "checks": checks(context, config, conn)?,
        "usage": usage(conn, since)?,
        "next": next,
        "off": off,
    }))
}

/// The job's state for its latest slot, or None when nothing was due since the last report.
fn judge(
    context: &Context,
    conn: &Connection,
    config: &Config,
    job: &Job,
    owed_from: DateTime<Utc>,
    since: DateTime<Utc>,
) -> Result<Option<Value>> {
    let zone = config.timezone;
    let Some(slot) = job
        .schedule
        .last_due(context.now)
        .filter(|slot| *slot >= owed_from)
    else {
        return Ok(None);
    };
    let entry = |state: &str, detail: String, run: Option<&Run>| {
        json!({
            "job": job.id,
            "state": state,
            "detail": detail,
            "slot": time::local(slot, zone),
            "run": run.map(|run| run.id),
            "outputs": run.map(|run| run.outputs.clone()).unwrap_or_default(),
        })
    };
    let results = runs::select(
        conn,
        "job = ?1 AND recorded_at >= ?2 ORDER BY recorded_at DESC, id DESC LIMIT 1",
        params![job.id, time::stamp(slot - EARLY)],
    )?;
    if let Some(run) = results.first() {
        if run.recorded_at.is_some_and(|at| at <= since) {
            return Ok(None);
        }
        let status = run.status.unwrap_or(Status::Failed);
        let summary = run.summary.clone().unwrap_or_default();
        if matches!(status, Status::Ok | Status::NoChange)
            && let Some(missing) = run.outputs.iter().find(|output| !exists(config, output))
        {
            return Ok(Some(entry(
                "failed",
                format!("{missing} is missing. It said: {summary}"),
                Some(run),
            )));
        }
        return Ok(Some(entry(status.name(), summary, Some(run))));
    }
    if context.now <= slot + job.late_after {
        return Ok(Some(entry(
            "scheduled",
            format!("due {}", time::spoken(slot, zone)),
            None,
        )));
    }
    let attempt = runs::select(
        conn,
        "job = ?1 AND (slot = ?2 OR queued_at >= ?3) ORDER BY id DESC LIMIT 1",
        params![job.id, time::stamp(slot), time::stamp(slot - EARLY)],
    )?;
    let detail = match attempt.first() {
        Some(run) if run.started_at.is_some() => format!(
            "started at {} and never finished",
            time::spoken(run.started_at.unwrap_or(slot), zone)
        ),
        Some(run) => format!("waited for {} and never started", run.app),
        None => format!("didn't run; it was due {}", time::spoken(slot, zone)),
    };
    Ok(Some(entry("late", detail, attempt.first())))
}

fn exists(config: &Config, output: &str) -> bool {
    if output.starts_with("https://") || output.starts_with("http://") {
        return url_answers(config, output);
    }
    std::fs::metadata(Path::new(output)).is_ok_and(|meta| meta.len() > 0)
}

fn url_answers(config: &Config, url: &str) -> bool {
    let Some(curl) = env::find(config, "curl") else {
        return true;
    };
    let spec = Spec {
        program: curl,
        args: [
            "-sS",
            "-L",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code} %{size_download}",
            "--max-time",
            "20",
            url,
        ]
        .iter()
        .map(|word| word.to_string())
        .collect(),
        cwd: std::env::temp_dir(),
        env: BTreeMap::new(),
        stdin: None,
    };
    let Ok(finished) = process::run(
        &spec,
        Output::Capture,
        URL_LIMIT + std::time::Duration::from_secs(5),
    ) else {
        return false;
    };
    let mut words = finished.stdout.split_whitespace();
    words.next() == Some("200")
        && words
            .next()
            .and_then(|size| size.parse::<u64>().ok())
            .unwrap_or(0)
            > 0
}

fn sandbox_failures(conn: &Connection, since: DateTime<Utc>, zone: Tz) -> Result<Vec<Value>> {
    let mut statement = conn.prepare(
        "SELECT run_id, job, at, detail FROM sandbox_failures WHERE at >= ?1 ORDER BY id",
    )?;
    let rows = statement.query_map([time::stamp(since)], |row| {
        Ok(json!({
            "run": row.get::<_, Option<i64>>(0)?,
            "job": row.get::<_, Option<String>>(1)?,
            "at": row.get::<_, String>(2)?,
            "detail": row.get::<_, String>(3)?,
        }))
    })?;
    let mut found = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    for failure in &mut found {
        if let Some(at) = failure["at"].as_str().and_then(time::parse) {
            failure["at"] = json!(time::local(at, zone));
        }
    }
    Ok(found)
}

/// Runs each folder's [[checks]] commands. Each prints `{"ok": bool, "text": "..."}` lines.
fn checks(context: &Context, config: &Config, conn: &Connection) -> Result<Vec<Value>> {
    let mut results = Vec::new();
    for path in state::folders(conn)? {
        let folder = match Folder::load(&path) {
            Ok(folder) => folder,
            Err(error) => {
                results.push(json!({ "check": path.display().to_string(), "ok": false, "text": error.message() }));
                continue;
            }
        };
        for check in &folder.checks {
            let name = check
                .strip_prefix(&folder.path)
                .unwrap_or(check)
                .display()
                .to_string();
            let mut env = env::base(context, config);
            if let Err(error) = tools::secrets_for(context, &folder, check, &mut env) {
                results.push(json!({ "check": name, "ok": false, "text": error.message() }));
                continue;
            }
            let spec = Spec {
                program: check.clone(),
                args: Vec::new(),
                cwd: folder.path.clone(),
                env,
                stdin: None,
            };
            match process::run(&spec, Output::Capture, std_duration(config.command_limit)) {
                Ok(finished) => {
                    let lines: Vec<Value> = finished
                        .stdout
                        .lines()
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                        .filter(|line| line["ok"].is_boolean())
                        .collect();
                    if !finished.succeeded() || lines.is_empty() {
                        let why = if finished.timed_out {
                            "timed out".to_string()
                        } else {
                            format!("printed no result: {}", finished.complaint())
                        };
                        results.push(json!({ "check": name, "ok": false, "text": why }));
                    }
                    for line in lines {
                        results.push(json!({ "check": name, "ok": line["ok"], "text": line["text"].as_str().unwrap_or_default() }));
                    }
                }
                Err(error) => {
                    results.push(json!({ "check": name, "ok": false, "text": error.message() }))
                }
            }
        }
    }
    Ok(results)
}

/// Token usage per job since the last report: each run's own and its reviews', summed by field.
fn usage(conn: &Connection, since: DateTime<Utc>) -> Result<Value> {
    let mut statement = conn.prepare(
        "SELECT job, usage FROM runs WHERE usage IS NOT NULL AND finished_at >= ?1
         UNION ALL
         SELECT runs.job, reviews.usage FROM reviews JOIN runs ON runs.id = reviews.run_id
         WHERE reviews.usage IS NOT NULL AND reviews.at >= ?1",
    )?;
    let rows = statement.query_map([time::stamp(since)], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut totals: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for row in rows {
        let (job, text) = row?;
        let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let total = totals.entry(job).or_default();
        for (field, value) in fields {
            if let Some(count) = value.as_u64() {
                let sum = total.get(&field).and_then(Value::as_u64).unwrap_or(0) + count;
                total.insert(field, json!(sum));
            }
        }
    }
    Ok(json!(totals))
}

pub fn markdown(report: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let mut out = format!("# Jethro report\n\nSince {}.\n", text(&report["since"]));
    if report["tick"]["stopped"] == json!(true) {
        let _ = match report["tick"]["last"].as_str() {
            Some(last) => write!(
                out,
                "\n**The tick has stopped.** Its last heartbeat was {last}. Is the computer asleep, or was `jethro install` undone?\n"
            ),
            None => write!(
                out,
                "\n**The tick has never run.** `jethro install` sets it up.\n"
            ),
        };
    }
    let list = |key: &str| report[key].as_array().cloned().unwrap_or_default();
    let jobs = list("jobs");
    let attention: Vec<&Value> = jobs
        .iter()
        .filter(|job| {
            ["needs_you", "failed", "late", "waiting"]
                .contains(&job["state"].as_str().unwrap_or_default())
        })
        .collect();
    let asks = list("asks");
    if !attention.is_empty() || !asks.is_empty() {
        out.push_str("\n## Needs you\n\n");
        for ask in &asks {
            let _ = write!(
                out,
                "- **Ask {}** ({}): {}",
                ask["number"],
                text(&ask["job"]),
                text(&ask["title"])
            );
            if !text(&ask["detail"]).is_empty() {
                let _ = write!(out, " {}", text(&ask["detail"]));
            }
            if ask["action"].is_object() {
                let args: Vec<String> = ask["action"]["args"]
                    .as_array()
                    .map(|args| args.iter().map(text).collect())
                    .unwrap_or_default();
                let _ = write!(
                    out,
                    " `jethro approve {}` runs `{} {}`; `jethro deny {}` drops it.",
                    ask["number"],
                    text(&ask["action"]["command"]),
                    args.join(" "),
                    ask["number"]
                );
            } else {
                let _ = write!(
                    out,
                    " `jethro close {}` once it's dealt with.",
                    ask["number"]
                );
            }
            out.push('\n');
        }
        for job in attention {
            let _ = writeln!(
                out,
                "- **{}** {}: {}",
                text(&job["job"]),
                text(&job["state"]).replace('_', " "),
                text(&job["detail"])
            );
        }
    }
    if !jobs.is_empty() {
        out.push_str("\n## Jobs\n\n| Job | State | Detail |\n|---|---|---|\n");
        for job in &jobs {
            let _ = writeln!(
                out,
                "| {} | {} | {} |",
                text(&job["job"]),
                text(&job["state"]),
                text(&job["detail"]).replace('|', "\\|")
            );
        }
    }
    let failures = list("sandbox_failures");
    if !failures.is_empty() {
        out.push_str("\n## Sandbox failures\n\n");
        for failure in failures {
            let _ = writeln!(
                out,
                "- {} (run {}), {}: {}",
                text(&failure["job"]),
                failure["run"],
                text(&failure["at"]),
                text(&failure["detail"])
            );
        }
    }
    let checks = list("checks");
    if !checks.is_empty() {
        out.push_str("\n## Checks\n\n");
        for check in checks {
            let mark = if check["ok"] == json!(true) {
                "ok"
            } else {
                "**failed**"
            };
            let _ = writeln!(
                out,
                "- {} {mark}: {}",
                text(&check["check"]),
                text(&check["text"])
            );
        }
    }
    if let Some(usage) = report["usage"]
        .as_object()
        .filter(|usage| !usage.is_empty())
    {
        out.push_str("\n## Token usage\n\n");
        for (job, fields) in usage {
            let parts: Vec<String> = fields
                .as_object()
                .map(|fields| {
                    fields
                        .iter()
                        .map(|(field, count)| format!("{count} {}", field.replace('_', " ")))
                        .collect()
                })
                .unwrap_or_default();
            let _ = writeln!(out, "- {job}: {}", parts.join(", "));
        }
    }
    let next = list("next");
    if !next.is_empty() {
        out.push_str("\n## Next\n\n");
        for run in next {
            let _ = writeln!(out, "- {}: {}", text(&run["job"]), text(&run["spoken"]));
        }
    }
    let off = list("off");
    if !off.is_empty() {
        let names: Vec<String> = off.iter().map(text).collect();
        let _ = write!(out, "\nOff: {}.\n", names.join(", "));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn at(text: &str) -> DateTime<Utc> {
        time::parse(text).unwrap()
    }

    /// The sample's weekly-brief runs Mondays at 05:00 Chicago; the bench's now is Mon 2026-12-07 08:00 Chicago.
    fn live_since_last_week(bench: &Bench) -> Connection {
        bench.ok(&["live", "weekly-brief"]);
        let conn = bench.context().open().unwrap();
        conn.execute(
            "UPDATE jobs SET live_since = '2026-11-30T00:00:00Z', schedule = 'Mon 05:00', schedule_since = '2026-11-30T00:00:00Z'",
            [],
        )
        .unwrap();
        conn
    }

    fn brief(report: &Value) -> Value {
        report["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["job"] == "weekly-brief")
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn queued(bench: &Bench, conn: &Connection) -> Run {
        let context = bench.context();
        let config = context.config().unwrap();
        let (_, job) = state::find(&context, conn, "weekly-brief").unwrap();
        let id = crate::runner::queue(
            &context,
            conn,
            &config,
            &job,
            Some(at("2026-12-07T11:00:00Z")),
        )
        .unwrap()
        .unwrap();
        runs::get(conn, id).unwrap()
    }

    #[test]
    fn a_due_job_with_no_result_is_scheduled_then_late() {
        let bench = Bench::sample();
        let conn = live_since_last_week(&bench);
        let report = bench.ok(&["status"]);
        assert_eq!(brief(&report)["state"], "scheduled");
        assert_eq!(report["tick"]["stopped"], true);
        assert_eq!(report["next"][0]["job"], "weekly-brief");
        assert_eq!(report["off"], json!(["claude-window"]));

        conn.execute("UPDATE jobs SET schedule_since = '2026-11-01T00:00:00Z', live_since = '2026-11-01T00:00:00Z'", [])
            .unwrap();
        let mut context = bench.context();
        context.now = at("2026-12-07T16:00:00Z");
        let config = context.config().unwrap();
        let report = build(&context, &conn, &config).unwrap();
        assert_eq!(brief(&report)["state"], "late");
        assert_eq!(
            brief(&report)["detail"],
            "didn't run; it was due Mon Dec 7, 5:00 AM"
        );

        queued(&bench, &conn);
        let report = build(&context, &conn, &config).unwrap();
        assert_eq!(
            brief(&report)["detail"],
            "waited for claude and never started"
        );
    }

    #[test]
    fn results_count_only_while_their_outputs_exist() {
        let bench = Bench::sample();
        let conn = live_since_last_week(&bench);
        let run = queued(&bench, &conn);
        std::fs::create_dir_all(&run.folder).unwrap();
        std::fs::write(run.folder.join("brief.md"), "This week").unwrap();
        bench.ok(&[
            "record",
            "weekly-brief",
            "ok",
            "Wrote it",
            "--output",
            "brief.md",
            "--run",
            &run.folder.display().to_string(),
        ]);
        let report = bench.ok(&["status"]);
        assert_eq!(brief(&report)["state"], "ok");
        assert_eq!(brief(&report)["detail"], "Wrote it");

        std::fs::remove_file(run.folder.join("brief.md")).unwrap();
        let report = bench.ok(&["status"]);
        assert_eq!(brief(&report)["state"], "failed");
        assert!(
            brief(&report)["detail"]
                .as_str()
                .unwrap()
                .contains("brief.md is missing")
        );
    }

    #[test]
    fn a_saved_report_starts_the_next() {
        let bench = Bench::sample();
        let conn = live_since_last_week(&bench);
        let run = queued(&bench, &conn);
        bench.ok(&[
            "record",
            "weekly-brief",
            "needs_you",
            "Pick a headline",
            "--run",
            &run.folder.display().to_string(),
        ]);
        bench.ok(&[
            "ask",
            "weekly-brief",
            "Pick a headline",
            "--detail",
            "Two are in the run folder.",
        ]);
        let markdown = bench
            .run(&["status", "--save", "--format", "markdown"])
            .stdout;
        assert!(markdown.contains("- **Ask 1** (weekly-brief): Pick a headline Two are in the run folder. `jethro close 1`"));
        assert!(markdown.contains("- **weekly-brief** needs you: Pick a headline"));
        assert!(markdown.contains("**The tick has never run.**"));

        let mut context = bench.context();
        context.now += Duration::minutes(5);
        let config = context.config().unwrap();
        let report = build(&context, &conn, &config).unwrap();
        assert_eq!(report["jobs"], json!([]));
        assert_eq!(report["asks"][0]["number"], 1);
    }

    #[test]
    fn checks_and_usage_are_reported() {
        let bench = Bench::sample();
        let conn = live_since_last_week(&bench);
        let script = bench.path("jobs/bin/backups");
        std::fs::write(
            &script,
            "#!/bin/sh\necho '{\"ok\": false, \"text\": \"The backup is 3 days old\"}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let toml = bench.path("jobs/jethro.toml");
        let text =
            std::fs::read_to_string(&toml).unwrap() + "\n[[checks]]\nrun = \"bin/backups\"\n";
        std::fs::write(&toml, text).unwrap();
        let run = queued(&bench, &conn);
        conn.execute(
            "UPDATE runs SET state = 'finished', finished_at = '2026-12-07T13:00:00Z', usage = '{\"input_tokens\": 10, \"output_tokens\": 4, \"service_tier\": \"standard\"}' WHERE id = ?1",
            [run.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO reviews (run_id, file, sha256, app, decision, usage, at) VALUES (?1, 'brief.md', 'x', 'codex', '{}', '{\"input_tokens\": 5}', '2026-12-07T13:10:00Z')",
            [run.id],
        )
        .unwrap();
        let report = bench.ok(&["status"]);
        assert_eq!(
            report["checks"],
            json!([{ "check": "bin/backups", "ok": false, "text": "The backup is 3 days old" }])
        );
        assert_eq!(
            report["usage"],
            json!({ "weekly-brief": { "input_tokens": 15, "output_tokens": 4 } })
        );
    }
}
