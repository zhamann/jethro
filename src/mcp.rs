use std::io::{BufRead, Write};

use serde_json::{Value, json};

use crate::asks;
use crate::command::{Command, Field, Input, Kind};
use crate::config::Config;
use crate::context::Context;
use crate::error::{Error, Result};
use crate::folder::{Effect, Folder};
use crate::job::{Evidence, Job};
use crate::review;
use crate::running::evidence;
use crate::runs::{self, Run, Status};
use crate::{state, tools};

const PROTOCOL: &str = "2025-06-18";

pub fn command() -> Command {
    Command::run(
        "serve",
        "Jethro's MCP server for one run: the record, ask, command and review tools. The app starts it; people never need to.",
        serve,
    )
    .keywords(&["mcp", "server", "tools", "agent"])
    .field(Field::flag("run", Kind::Integer, "The run it serves.").required())
}

fn serve(context: &Context, input: &Input) -> Result<Value> {
    let run = input.integer("run").unwrap_or_default();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_on(context, run, stdin.lock(), stdout.lock())?;
    Ok(Value::Null)
}

pub fn serve_on(
    context: &Context,
    run: i64,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(context, run, &message),
            Err(_) => Some(failure(Value::Null, -32700, "That wasn't JSON.")),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

pub fn handle(context: &Context, run: i64, message: &Value) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "jethro", "version": env!("CARGO_PKG_VERSION") },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => list(context, run).map(|tools| json!({ "tools": tools })),
        "tools/call" => {
            let name = message["params"]["name"].as_str().unwrap_or_default();
            let arguments = message["params"]["arguments"].clone();
            return Some(success(id, call(context, run, name, &arguments)));
        }
        _ => {
            return Some(failure(
                id,
                -32601,
                &format!("Jethro has no method {method}."),
            ));
        }
    };
    Some(match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err(error) => failure(id, -32603, error.message()),
    })
}

fn success(id: Value, outcome: Result<Value>) -> Value {
    let (text, is_error) = match outcome {
        Ok(value) => (value.to_string(), false),
        Err(error) => (error.message().to_string(), true),
    };
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }], "isError": is_error },
    })
}

fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

struct Scene {
    config: Config,
    conn: rusqlite::Connection,
    run: Run,
    folder: Folder,
    job: Job,
}

fn scene(context: &Context, id: i64) -> Result<Scene> {
    let conn = context.open()?;
    let config = context.config()?;
    let run = runs::get(&conn, id)?;
    let (folder, job) = state::find(context, &conn, &run.job)?;
    Ok(Scene {
        config,
        conn,
        run,
        folder,
        job,
    })
}

fn list(context: &Context, id: i64) -> Result<Vec<Value>> {
    let scene = scene(context, id)?;
    let usable = scene
        .job
        .tools(&scene.folder, &[Effect::Read, Effect::Change]);
    let proposable = scene.job.tools(&scene.folder, &[Effect::Contact]);
    let mut found = vec![
        json!({
            "name": "record",
            "description": "Record this run's result: ok, no_change, waiting, needs_you or failed, with a one-line summary and the files you produced. Call it once, at the end.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": Status::NAMES },
                    "summary": { "type": "string", "description": "One line of at most 500 characters." },
                    "outputs": { "type": "array", "items": { "type": "string" }, "description": "Files you produced, relative to your working folder." },
                },
                "required": ["status", "summary"],
            },
        }),
        json!({
            "name": "ask",
            "description": format!(
                "Add something only a person can decide. {}",
                if proposable.is_empty() {
                    "This job has no actions to propose.".to_string()
                } else {
                    format!("To propose an action that runs only if they approve, give `action` with one of:\n{}", tools::listing(&proposable))
                }
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "What needs deciding, in one line." },
                    "detail": { "type": "string", "description": "What the person needs to decide well." },
                    "action": {
                        "type": "object",
                        "properties": {
                            "command": { "type": "string" },
                            "args": { "type": "array", "items": { "type": "string" } },
                        },
                        "required": ["command"],
                    },
                },
                "required": ["title"],
            },
        }),
    ];
    if !usable.is_empty() {
        found.push(json!({
            "name": "command",
            "description": format!("Run one of this job's commands with the arguments given. It returns the exit code, output and errors. The commands:\n{}", tools::listing(&usable)),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "enum": usable.iter().map(|tool| tool.name.clone()).collect::<Vec<_>>() },
                    "args": { "type": "array", "items": { "type": "string" } },
                },
                "required": ["name"],
            },
        }));
    }
    if scene.job.review.is_some() {
        found.push(json!({
            "name": "review",
            "description": "Have a draft in your working folder independently reviewed. The reviewer applies its own fixes to the file; fix the findings it lists and review again until it approves.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "description": "The draft, relative to your working folder." },
                    "context": { "type": "array", "items": { "type": "string" }, "description": "Other files in your working folder the reviewer should see." },
                },
                "required": ["file"],
            },
        }));
    }
    Ok(found)
}

fn call(context: &Context, id: i64, name: &str, arguments: &Value) -> Result<Value> {
    let scene = scene(context, id)?;
    if scene.run.state != "running" {
        return Err(Error::failed(
            "This run has ended, so its tools are closed.",
        ));
    }
    let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_string();
    let list = |value: &Value| -> Vec<String> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    match name {
        "record" => record(
            context,
            &scene,
            &text("status"),
            &text("summary"),
            &list(&arguments["outputs"]),
        ),
        "ask" => {
            let action = match arguments.get("action").filter(|action| action.is_object()) {
                Some(action) => Some(asks::proposal(
                    &scene.folder,
                    &scene.job,
                    &scene.run,
                    action["command"].as_str().unwrap_or_default(),
                    &list(&action["args"]),
                )?),
                None => None,
            };
            let number = asks::create(
                &scene.conn,
                &scene.job.id,
                Some(scene.run.id),
                &text("title"),
                &text("detail"),
                action.as_ref(),
                context.now,
            )?;
            Ok(json!({ "number": number }))
        }
        "command" => {
            let tool = tools::find(&scene.folder, &scene.job, &text("name"))?;
            if tool.effect == Effect::Contact {
                return Err(Error::failed(format!(
                    "{} contacts someone, so it runs only when a person approves it. Propose it with the ask tool's action.",
                    tool.name
                )));
            }
            tools::invoke(
                context,
                &scene.config,
                &tools::Call {
                    folder: &scene.folder,
                    job: &scene.job,
                    tool,
                    args: &list(&arguments["args"]),
                    run: &scene.run,
                    live: scene.run.live,
                },
            )
        }
        "review" => review::review(
            context,
            &scene.conn,
            &scene.config,
            &scene.run,
            &scene.job,
            &text("file"),
            &list(&arguments["context"]),
        ),
        other => Err(Error::failed(format!("Jethro has no tool {other}."))),
    }
}

fn record(
    context: &Context,
    scene: &Scene,
    status: &str,
    summary: &str,
    outputs: &[String],
) -> Result<Value> {
    let status = Status::parse(status).ok_or_else(|| {
        Error::usage("The status is ok, no_change, waiting, needs_you or failed.")
    })?;
    if status == Status::Ok && scene.job.evidence == Evidence::Url {
        return Err(Error::failed(
            "This job proves itself with a published URL, so the command that publishes records ok. Record anything else here.",
        ));
    }
    let outputs = evidence(&scene.job, &scene.run, status, outputs, "outputs")?;
    runs::record(
        &scene.conn,
        scene.run.id,
        status,
        summary,
        &outputs,
        context.now,
    )?;
    Ok(json!({ "recorded": status.name() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;

    fn running(bench: &Bench, job: &str) -> i64 {
        let context = bench.context();
        let conn = context.open().unwrap();
        let config = context.config().unwrap();
        let (_, found) = state::find(&context, &conn, job).unwrap();
        let id = crate::runner::queue(&context, &conn, &config, &found, None)
            .unwrap()
            .unwrap();
        let run = runs::get(&conn, id).unwrap();
        std::fs::create_dir_all(&run.folder).unwrap();
        runs::start(&conn, id, &bench.path("log"), context.now).unwrap();
        id
    }

    fn talk(bench: &Bench, run: i64, messages: &[Value]) -> Vec<Value> {
        let input: String = messages
            .iter()
            .map(|message| format!("{message}\n"))
            .collect();
        let mut output = Vec::new();
        serve_on(&bench.context(), run, input.as_bytes(), &mut output).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn tool(name: &str, arguments: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
    }

    fn text(reply: &Value) -> (String, bool) {
        (
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string(),
            reply["result"]["isError"].as_bool().unwrap(),
        )
    }

    #[test]
    fn lists_only_the_tools_a_job_can_use() {
        let bench = Bench::sample();
        let run = running(&bench, "weekly-brief");
        let replies = talk(
            &bench,
            run,
            &[
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            ],
        );
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "jethro");
        let names: Vec<&str> = replies[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["record", "ask", "command", "review"]);
        let command = &replies[1]["result"]["tools"][2];
        assert_eq!(
            command["inputSchema"]["properties"]["name"]["enum"],
            json!(["feeds", "publish"])
        );
    }

    #[test]
    fn runs_read_commands_and_refuses_changes_while_off() {
        let bench = Bench::sample();
        let run = running(&bench, "weekly-brief");
        let replies = talk(
            &bench,
            run,
            &[
                tool("command", json!({ "name": "feeds" })),
                tool("command", json!({ "name": "publish" })),
                tool("command", json!({ "name": "nope" })),
            ],
        );
        let (feeds, failed) = text(&replies[0]);
        assert!(!failed, "{feeds}");
        assert!(feeds.contains("Lanternfish"));
        let (publish, failed) = text(&replies[1]);
        assert!(failed);
        assert!(publish.contains("isn't live, so this run is a rehearsal"));
        assert!(text(&replies[2]).0.contains("can't use the command nope"));
    }

    #[test]
    fn records_with_the_jobs_evidence() {
        let bench = Bench::sample();
        let run = running(&bench, "weekly-brief");
        let replies = talk(
            &bench,
            run,
            &[
                tool("record", json!({ "status": "ok", "summary": "Done" })),
                tool(
                    "record",
                    json!({ "status": "ok", "summary": "Done", "outputs": ["brief.md"] }),
                ),
                tool(
                    "record",
                    json!({ "status": "needs_you", "summary": "Can't reach the feed" }),
                ),
            ],
        );
        assert!(
            text(&replies[0])
                .0
                .contains("evidence is a file: give it with outputs")
        );
        assert!(text(&replies[1]).0.contains("doesn't exist or is empty"));
        assert_eq!(
            text(&replies[2]),
            (json!({ "recorded": "needs_you" }).to_string(), false)
        );
        let conn = bench.context().open().unwrap();
        assert_eq!(
            runs::get(&conn, run).unwrap().status,
            Some(Status::NeedsYou)
        );
    }

    #[test]
    fn contact_commands_wait_for_approval() {
        let bench = Bench::sample();
        bench.add_contact_command();
        let run = running(&bench, "weekly-brief");
        let folder = runs::get(&bench.context().open().unwrap(), run)
            .unwrap()
            .folder;
        std::fs::write(folder.join("note.md"), "Hello").unwrap();
        let replies = talk(
            &bench,
            run,
            &[
                tool("command", json!({ "name": "email", "args": ["note.md"] })),
                tool(
                    "ask",
                    json!({ "title": "Send the note?", "action": { "command": "email", "args": ["note.md"] } }),
                ),
                tool(
                    "ask",
                    json!({ "title": "Send the note?", "action": { "command": "email", "args": ["note.md"] } }),
                ),
            ],
        );
        assert!(
            text(&replies[0])
                .0
                .contains("runs only when a person approves it")
        );
        assert_eq!(text(&replies[1]).0, text(&replies[2]).0);
        let asks = bench.ok(&["asks"]);
        assert_eq!(asks[0]["action"]["command"], "email");

        std::fs::write(folder.join("note.md"), "Changed").unwrap();
        assert!(
            bench
                .fails(&["approve", "1"])
                .contains("changed since the ask")
        );
        let approved = bench.ok(&["approve", "1", "--accept-changes"]);
        assert_eq!(approved["succeeded"], true);
        assert!(
            approved["result"]["stdout"]
                .as_str()
                .unwrap()
                .contains("sent Changed")
        );
        assert_eq!(bench.ok(&["asks"]), json!([]));
        assert!(bench.fails(&["approve", "1"]).contains("already approved"));
    }
}
