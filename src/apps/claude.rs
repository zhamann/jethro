//! How to start Claude Code. Nothing outside this module names its flags.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{SERVER, Sandbox, Server, words};

const TOOLS: &str = "Bash,Read,Edit,Write,Glob,Grep,WebSearch,WebFetch";
const WEB: &str = "WebSearch,WebFetch";

pub fn agent(model: Option<&str>, sandbox: &Sandbox, server: &Server, label: &str) -> Vec<String> {
    let rule = |tool: &str, path: &Path| format!("{tool}(/{}/**)", path.display());
    let mut allow = words(&["Bash", "Glob", "Grep", "WebSearch", "WebFetch"]);
    allow.push(format!("mcp__{SERVER}"));
    for path in sandbox.readable.iter().chain([&sandbox.work]) {
        allow.push(rule("Read", path));
    }
    allow.push(rule("Edit", &sandbox.work));
    allow.push(rule("Write", &sandbox.work));
    let paths = |paths: &[PathBuf]| -> Vec<String> {
        paths
            .iter()
            .map(|path| path.display().to_string())
            .collect()
    };
    let mut readable = paths(&sandbox.readable);
    readable.push(sandbox.work.display().to_string());
    let settings = json!({
        "permissions": { "allow": allow, "deny": [] },
        "sandbox": {
            "enabled": true,
            "failIfUnavailable": true,
            "allowUnsandboxedCommands": false,
            "autoAllowBashIfSandboxed": true,
            "filesystem": {
                "allowWrite": [sandbox.work.display().to_string()],
                "denyRead": paths(&sandbox.hidden),
                "allowRead": readable,
            },
        },
    });
    let servers = json!({ "mcpServers": { SERVER: {
        "command": server.program.display().to_string(),
        "args": server.args,
    }}});
    let mut args = model_flag(model);
    args.extend(words(&[
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-mode",
        "dontAsk",
        "--permission-prompts",
        "none",
        "--setting-sources",
        "",
        "--settings",
    ]));
    args.push(settings.to_string());
    args.extend(words(&["--strict-mcp-config", "--mcp-config"]));
    args.push(servers.to_string());
    args.extend(words(&["--tools", TOOLS, "--name", label]));
    args
}

/// A reviewer with the web tools and nothing else. It answers on stdout.
pub fn reviewer(model: Option<&str>, schema: &str) -> Vec<String> {
    let mut args = model_flag(model);
    args.extend(words(&[
        "-p",
        "--output-format",
        "json",
        "--json-schema",
        schema,
    ]));
    args.extend(words(&[
        "--tools",
        WEB,
        "--allowedTools",
        WEB,
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
    ]));
    args
}

pub fn review_answer(stdout: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(stdout.trim()).ok()?;
    if value.get("is_error") == Some(&Value::Bool(true)) {
        return None;
    }
    value
        .get("structured_output")
        .cloned()
        .filter(|value| !value.is_null())
}

pub fn ping() -> Vec<String> {
    words(&[
        "-p",
        "--model",
        "haiku",
        "--effort",
        "low",
        "--tools",
        "",
        "--system-prompt",
        "Reply OK.",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--output-format",
        "json",
        "OK?",
    ])
}

pub fn status() -> Vec<String> {
    words(&["auth", "status"])
}

pub fn signed_in(stdout: &str) -> bool {
    serde_json::from_str::<Value>(stdout).is_ok_and(|status| status["loggedIn"] == json!(true))
}

pub const SIGN_IN: &str = "claude auth login";

fn model_flag(model: Option<&str>) -> Vec<String> {
    model
        .map(|model| words(&["--model", model]))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::tests::{after, sandbox, server};

    #[test]
    fn sandboxes_the_shell_and_reaches_the_server() {
        let args = agent(Some("opus"), &sandbox(), &server(), "brief 1");
        assert_eq!(&args[..3], ["--model", "opus", "-p"]);
        let settings: Value = serde_json::from_str(after(&args, "--settings")).unwrap();
        let filesystem = &settings["sandbox"]["filesystem"];
        assert_eq!(filesystem["allowWrite"], json!(["/data/runs/brief/1"]));
        assert_eq!(filesystem["denyRead"], json!(["/home/u", "/data"]));
        assert_eq!(
            filesystem["allowRead"],
            json!(["/jobs", "/data/runs/brief/1"])
        );
        assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        assert!(allow.contains(&json!("mcp__jethro")));
        assert!(allow.contains(&json!("Edit(//data/runs/brief/1/**)")));
        let servers: Value = serde_json::from_str(after(&args, "--mcp-config")).unwrap();
        assert_eq!(
            servers["mcpServers"]["jethro"]["args"],
            json!(["serve", "--run", "7"])
        );
        assert_eq!(after(&args, "--setting-sources"), "");
    }

    #[test]
    fn reads_review_answers_and_sign_in() {
        let answer = r#"{"type":"result","is_error":false,"structured_output":{"approved":true}}"#;
        assert_eq!(review_answer(answer), Some(json!({"approved": true})));
        assert_eq!(
            review_answer(r#"{"is_error":true,"structured_output":{}}"#),
            None
        );
        assert!(signed_in(r#"{"loggedIn": true}"#));
        assert!(!signed_in(r#"{"loggedIn": false}"#));
    }
}
