use std::collections::BTreeMap;

use jiff::{Timestamp, ToSpan};

use crate::context::Context;
use crate::error::Result;
use crate::jobs::Jobs;
use crate::lock::Lock;
use crate::store::{Agent, Run, Tokens};
use crate::time::{length, spoken};

const RECENT: u32 = 20;
const SUMMARY: usize = 60;

pub fn status(context: &Context) -> Result<String> {
    let (store, settings) = context.installed()?;
    let jobs = Jobs::load(&settings.jobs_file)?;
    let now = context.now();
    let file = settings.jobs_file.display();
    let mut lines = vec![if settings.is_on {
        format!(
            "The schedule is on. It checks {file} every {}m, and last did at {}.",
            settings.every_minutes,
            spoken(settings.checked_at, &context.zone)
        )
    } else {
        format!("The schedule is off. `jethro install {file}` turns it on.")
    }];
    let waiting: BTreeMap<String, Timestamp> = store
        .unfinished()?
        .into_iter()
        .filter(|run| run.started.is_none())
        .filter_map(|run| Some((run.job, run.due?)))
        .collect();
    let mut rows = vec![["JOB", "LAST RUN", "RESULT", "NEXT RUN", "SUMMARY"].map(String::from)];
    for job in &jobs.jobs {
        let last = store.last_started(&job.name)?;
        let busy = is_busy(context, &job.name)?;
        let started = last.as_ref().and_then(|run| run.started.as_ref());
        let next = match waiting.get(&job.name) {
            Some(due) if *due <= now => "waiting".to_string(),
            Some(due) => spoken(*due, &context.zone),
            None => job
                .schedule
                .next_due(now, &context.zone)
                .filter(|_| settings.is_on)
                .map_or("-".to_string(), |at| spoken(at, &context.zone)),
        };
        let summary = last
            .as_ref()
            .and_then(|run| run.finished.as_ref())
            .map(|finished| shortened(&finished.summary))
            .unwrap_or_default();
        rows.push([
            job.name.clone(),
            started.map_or("never".to_string(), |run| spoken(run.at, &context.zone)),
            last.as_ref()
                .map_or(String::new(), |run| result(run, busy).to_string()),
            next,
            summary,
        ]);
    }
    lines.push(String::new());
    lines.extend(aligned(&rows));
    Ok(lines.join("\n"))
}

pub fn history(context: &Context, name: &str) -> Result<String> {
    let (store, settings) = context.installed()?;
    let runs = store.history(name, RECENT)?;
    if runs.is_empty() {
        Jobs::load(&settings.jobs_file)?.find(name)?;
        return Ok(format!("{name} hasn't run yet."));
    }
    let busy = is_busy(context, name)?;
    let mut entries = Vec::new();
    for run in &runs {
        entries.push(entry(context, run, &store.agents(run.id)?, busy));
    }
    Ok(entries.join("\n\n"))
}

pub fn usage(context: &Context, days: u32) -> Result<String> {
    let (store, _) = context.installed()?;
    let period = match days {
        1 => "day".to_string(),
        days => format!("{days} days"),
    };
    let used = store.usage(context.now() - (i64::from(days) * 24).hours())?;
    if used.is_empty() {
        return Ok(format!("No agents have run in the last {period}."));
    }
    let mut rows = vec![["JOB", "MODEL", "RUNS", "IN", "CACHED", "OUT"].map(String::from)];
    for usage in used {
        let Tokens {
            input,
            cached,
            output,
        } = usage.tokens;
        rows.push([
            usage.job,
            usage.model,
            grouped(usage.runs),
            grouped(input),
            grouped(cached),
            grouped(output),
        ]);
    }
    let heading = format!("Tokens agents used in the last {period}, most first:\n");
    Ok([vec![heading], aligned(&rows)].concat().join("\n"))
}

fn entry(context: &Context, run: &Run, agents: &[Agent], busy: bool) -> String {
    let zone = &context.zone;
    let Some(started) = &run.started else {
        return match run.due.filter(|due| *due > context.now()) {
            Some(due) => format!("Runs again {}", spoken(due, zone)),
            None => "Waiting to start".to_string(),
        };
    };
    let mut heading = format!("{}  {}", spoken(started.at, zone), result(run, busy));
    let mut lines = Vec::new();
    if let Some(finished) = &run.finished {
        let took = finished.at.duration_since(started.at);
        heading.push_str(&format!(
            " in {}",
            length(took.try_into().unwrap_or_default())
        ));
        lines.push(finished.summary.clone());
    }
    for agent in agents {
        lines.push(format!(
            "{}: {} tokens in, {} cached, {} out",
            agent.model.as_deref().unwrap_or(&agent.app),
            grouped(agent.tokens.input),
            grouped(agent.tokens.cached),
            grouped(agent.tokens.output)
        ));
    }
    for (label, path) in [("Files", &started.folder), ("Log", &started.log)] {
        lines.push(if path.exists() {
            format!("{label}: {}", path.display())
        } else {
            format!("{label}: deleted")
        });
    }
    lines
        .into_iter()
        .fold(heading, |entry, line| format!("{entry}\n  {line}"))
}

fn is_busy(context: &Context, job: &str) -> Result<bool> {
    Ok(Lock::holder(&context.job_lock(job))?.is_some())
}

fn result(run: &Run, busy: bool) -> &'static str {
    match &run.finished {
        Some(finished) => finished.outcome.name(),
        None if busy => "running",
        None => "cut off",
    }
}

fn shortened(text: &str) -> String {
    if text.chars().count() <= SUMMARY {
        return text.to_string();
    }
    let kept: String = text.chars().take(SUMMARY - 1).collect();
    format!("{}…", kept.trim_end())
}

fn grouped(number: i64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn aligned<const COLUMNS: usize>(rows: &[[String; COLUMNS]]) -> Vec<String> {
    let widths: Vec<usize> = (0..COLUMNS)
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:<width$}"))
                .collect();
            cells.join("  ").trim_end().to_string()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
