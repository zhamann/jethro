use serde_json::{Value, json};

use crate::command::{Command, Field, Input, Kind};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::folders::absolute;
use crate::{files, folder, job, state, time};

pub fn commands() -> Vec<Command> {
    vec![
        Command::run(
            "list",
            "Every job in every registered folder: whether it's live, its app, its schedule and its next run. Checks every header.",
            list,
        )
        .keywords(&["jobs", "show", "all", "schedule", "next", "check"]),
        Command::run(
            "new",
            "Make a job from the template inside a registered jobs folder. It starts off; switch it on with `jethro live`.",
            new,
        )
        .keywords(&["create", "job", "add", "template", "make"])
        .field(Field::positional(
            "path",
            Kind::Text,
            "The job's new folder, like ~/jobs/news/weekly-brief. The last part becomes its id.",
        )),
        Command::run(
            "live",
            "Switch a job on, so it runs on its schedule and its change commands work.",
            live,
        )
        .keywords(&["switch", "on", "enable", "start", "schedule", "activate", "turn"])
        .field(Field::positional("id", Kind::Text, "The job's id.")),
        Command::run(
            "off",
            "Switch a job off. It stops running on its schedule; `jethro run` still rehearses it.",
            off,
        )
        .keywords(&["switch", "disable", "stop", "pause", "deactivate", "turn"])
        .field(Field::positional("id", Kind::Text, "The job's id.")),
    ]
}

fn list(context: &Context, _: &Input) -> Result<Value> {
    let conn = context.open()?;
    let config = context.config()?;
    let mut jobs = Vec::new();
    for found in state::everything(&config, &conn)? {
        for job in &found.jobs {
            let switch = state::switch(&conn, &job.id)?;
            let mut value = job.summary();
            value["folder"] = json!(found.folder.path.display().to_string());
            value["live"] = json!(switch.live);
            value["next"] = json!(
                job.schedule
                    .next_due(context.now)
                    .map(|at| time::local(at, config.timezone))
            );
            jobs.push(value);
        }
    }
    Ok(Value::Array(jobs))
}

fn new(context: &Context, input: &Input) -> Result<Value> {
    let conn = context.open()?;
    let dir = files::resolve(&absolute(context, input.required("path")));
    let folders = state::folders(&conn)?;
    let inside = |folder: &&std::path::PathBuf| dir.starts_with(folder);
    if !folders.iter().any(|folder| inside(&folder)) {
        let shown = dir.display();
        return Err(Error::usage(format!(
            "{shown} isn't inside a registered jobs folder; `jethro folders` lists them."
        )));
    }
    let id = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| folder::is_name(name))
        .ok_or_else(|| {
            Error::usage("A job's folder name becomes its id: lowercase words joined by hyphens.")
        })?;
    let config = context.config()?;
    if state::everything(&config, &conn)?
        .iter()
        .any(|found| found.jobs.iter().any(|job| job.id == id))
    {
        return Err(Error::failed(format!("A job already has the id {id}.")));
    }
    let file = dir.join(job::FILE);
    let title = id.replace('-', " ");
    let title = format!("{}{}", title[..1].to_uppercase(), &title[1..]);
    let contents = job::TEMPLATE.replace("ID", &id).replace("NAME", &title);
    if !files::write_new(&file, &contents)? {
        return Err(Error::failed(format!("{} already exists.", file.display())));
    }
    Ok(json!({ "id": id, "file": file.display().to_string(), "live": false }))
}

fn live(context: &Context, input: &Input) -> Result<Value> {
    switch(context, input.required("id"), true)
}

fn off(context: &Context, input: &Input) -> Result<Value> {
    switch(context, input.required("id"), false)
}

fn switch(context: &Context, id: &str, live: bool) -> Result<Value> {
    let conn = context.open()?;
    let (_, job) = state::find(context, &conn, id)?;
    state::set_live(&conn, &job.id, live, context.now)?;
    let config = context.config()?;
    let mut value = json!({ "id": job.id, "live": live });
    if live {
        value["next"] = json!(
            job.schedule
                .next_due(context.now)
                .map(|at| time::local(at, config.timezone))
        );
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use crate::testing::Bench;

    #[test]
    fn new_jobs_start_off_and_switch_on_and_off() {
        let bench = Bench::new();
        bench.ok(&["init", "jobs"]);
        let made = bench.ok(&["new", "jobs/news/weekly-brief"]);
        assert_eq!(made["id"], "weekly-brief");
        let listed = bench.ok(&["list"]);
        let brief = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["id"] == "weekly-brief")
            .unwrap();
        assert_eq!(brief["live"], false);
        assert_eq!(brief["next"], "2026-12-07T09:00:00-06:00");

        assert_eq!(bench.ok(&["live", "weekly-brief"])["live"], true);
        assert_eq!(bench.ok(&["off", "weekly-brief"])["live"], false);
        assert!(
            bench
                .fails(&["live", "nope"])
                .starts_with("No job has the id nope.")
        );
        assert!(
            bench
                .fails(&["new", "jobs/news/weekly-brief"])
                .contains("already has the id")
        );
    }

    #[test]
    fn one_bad_header_stops_the_list() {
        let bench = Bench::new();
        bench.ok(&["init", "jobs"]);
        std::fs::write(
            bench.path("jobs/example/AUTOMATION.md"),
            "---\nid: example\n---\n",
        )
        .unwrap();
        assert!(bench.fails(&["list"]).contains("the header needs"));
    }
}
