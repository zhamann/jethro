use jiff::ToSpan;

use crate::context::Context;
use crate::error::Result;
use crate::jobs::Jobs;
use crate::lock::Lock;
use crate::store::{Run, State, Time, Tokens};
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
            shown(&settings.checked_at, context)
        )
    } else {
        format!("The schedule is off. `jethro install {file}` turns it on.")
    }];
    let mut rows = vec![["JOB", "LAST RUN", "RESULT", "NEXT RUN", "SUMMARY"].map(String::from)];
    for job in &jobs.jobs {
        let last = store.last_started(&job.name)?.map(|run| run.state);
        let (last, result, summary) = match last {
            None | Some(State::Waiting) => ("never".to_string(), "", String::new()),
            Some(State::Started(started)) => (
                shown(&started.at, context),
                running_or_cut_off(context, &job.name)?,
                String::new(),
            ),
            Some(State::Finished(started, finished)) => (
                shown(&started.at, context),
                finished.outcome.name(),
                shortened(&finished.summary),
            ),
        };
        let next = match store.next_due(&job.name)? {
            Some(due) if due <= now => "waiting".to_string(),
            Some(due) => spoken(due, &context.zone),
            None => job
                .schedule
                .next_due(now, &context.zone)
                .filter(|_| settings.is_on)
                .map_or("-".to_string(), |at| spoken(at, &context.zone)),
        };
        rows.push([job.name.clone(), last, result.to_string(), next, summary]);
    }
    lines.push(String::new());
    lines.extend(aligned(&rows));
    let problems = store.unreadable_times()?;
    if !problems.is_empty() {
        lines.push(String::new());
        lines.extend(problems);
    }
    Ok(lines.join("\n"))
}

pub fn history(context: &Context, name: &str) -> Result<String> {
    let (store, settings) = context.installed()?;
    let runs = store.history(name, RECENT)?;
    if runs.is_empty() {
        Jobs::load(&settings.jobs_file)?.find(name)?;
        return Ok(format!("{name} hasn't run yet."));
    }
    let mut entries = Vec::new();
    for run in &runs {
        entries.push(entry(context, run, &store.tokens_by_model(run.id)?)?);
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

fn entry(context: &Context, run: &Run, agents: &[(String, Tokens)]) -> Result<String> {
    let (started, result, summary) = match &run.state {
        State::Waiting => {
            return Ok(match &run.due {
                Some(Time::At(due)) if *due > context.now() => {
                    format!("Runs again {}", spoken(*due, &context.zone))
                }
                Some(Time::Unreadable(_)) => "Skipped, due at an unreadable time".to_string(),
                Some(Time::At(_)) | None => "Waiting to start".to_string(),
            });
        }
        State::Started(started) => {
            let result = running_or_cut_off(context, &run.job)?;
            (started, result.to_string(), None)
        }
        State::Finished(started, finished) => {
            let name = finished.outcome.name();
            let result = match (&started.at, &finished.at) {
                (Time::At(started), Time::At(finished)) => {
                    let took = finished.duration_since(*started);
                    format!("{name} in {}", length(took.try_into().unwrap_or_default()))
                }
                (Time::Unreadable(_), _) | (_, Time::Unreadable(_)) => name.to_string(),
            };
            (started, result, Some(finished.summary.clone()))
        }
    };
    let heading = format!("{}  {result}", shown(&started.at, context));
    let agents = agents.iter().map(|(model, tokens)| {
        format!(
            "{model}: {} tokens in, {} cached, {} out",
            grouped(tokens.input),
            grouped(tokens.cached),
            grouped(tokens.output)
        )
    });
    let files = [("Files", &started.folder), ("Log", &started.log)].map(|(label, path)| {
        if path.exists() {
            format!("{label}: {}", path.display())
        } else {
            format!("{label}: deleted")
        }
    });
    let lines = [heading].into_iter().chain(summary).chain(agents);
    Ok(lines.chain(files).collect::<Vec<_>>().join("\n  "))
}

fn shown(time: &Time, context: &Context) -> String {
    match time {
        Time::At(at) => spoken(*at, &context.zone),
        Time::Unreadable(_) => "an unreadable time".to_string(),
    }
}

fn running_or_cut_off(context: &Context, job: &str) -> Result<&'static str> {
    let holder = Lock::holder(&context.job_lock(job))?;
    Ok(holder.map_or("cut off", |_| "running"))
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
